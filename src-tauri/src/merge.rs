//! Merging a branch into the checked-out one, and finishing a merge that
//! stopped on conflicts in the app: per file, keep one side (`checkout
//! --ours/--theirs` and `add`, or `rm` when that side deleted it), or mark a
//! file fixed in an editor as resolved; then commit the merge or abort it.
//! Uncommitted changes are stashed first (asked together with the merge), so
//! an abort never has to untangle them. Nothing is signed, checked with gpg
//! or pushed; hooks and merge drivers from the repo's own config pass the
//! shared trust check first.

use super::create::{fold_case, run_op, run_op_as, OpCtx};
use super::fetch::{assess, git_env, git_error, read_trust_config, sanitize, trust_gate, GitResult};
use super::refedit::{case_sibling, exact};
use super::switch::{is_ancestor, rev, stash_note, succeeded, timeout_text, Steps, Stop};
use super::*;

/// MERGE_MSG is read up to this size.
const MAX_MSG_FILE: u64 = 64 << 10;
/// A longer commit message (UTF-16 units) is refused: the Windows command line holds about 32K.
const MAX_MESSAGE: usize = 10_000;
/// Work tree files bigger than this are not read for conflict markers.
const MAX_SCAN: u64 = 8 << 20;
const STASH_PREFIX: &str = "GitKrapao: before merging ";

/// A merge (or another operation git stops on conflicts) in progress in a work tree.
#[derive(Serialize)]
#[cfg_attr(test, derive(ts_rs::TS), ts(export))]
#[serde(rename_all = "camelCase")]
pub(crate) struct InProgress {
    /// "merge", "rebase", "cherry-pick" or "revert".
    pub kind: String,
    /// The branch being merged, as MERGE_MSG names it ("feat", "origin/feat").
    pub theirs: Option<String>,
    /// The commit being merged (MERGE_HEAD), so a message draft belongs to one merge.
    pub head: Option<String>,
    /// MERGE_MSG without its comment lines: the commit message to start from.
    pub message: String,
}

/// What the work tree is in the middle of, from its own git dir (a linked
/// worktree has its own MERGE_HEAD).
fn in_progress(git_dir: &Path) -> Option<&'static str> {
    if git_dir.join("MERGE_HEAD").is_file() {
        Some("merge")
    } else if git_dir.join("rebase-merge").is_dir() || git_dir.join("rebase-apply").is_dir() {
        Some("rebase")
    } else if git_dir.join("CHERRY_PICK_HEAD").is_file() {
        Some("cherry-pick")
    } else if git_dir.join("REVERT_HEAD").is_file() {
        Some("revert")
    } else {
        None
    }
}

fn read_capped(p: &Path, cap: u64) -> Option<String> {
    let mut b = Vec::new();
    std::fs::File::open(p).ok()?.take(cap).read_to_end(&mut b).ok()?;
    Some(String::from_utf8_lossy(&b).into_owned())
}

/// "Merge branch 'feat'" or "Merge remote-tracking branch 'origin/feat' into x" -> the branch.
fn merged_name(msg: &str) -> Option<String> {
    let first = msg.lines().next()?;
    let rest = first.strip_prefix("Merge branch '").or_else(|| first.strip_prefix("Merge remote-tracking branch '"))?;
    rest.split_once('\'').map(|(n, _)| n.to_string()).filter(|n| !n.is_empty())
}

/// The state for the WIP card (work_status).
pub(crate) fn read_in_progress(git_dir: &Path) -> Option<InProgress> {
    let kind = in_progress(git_dir)?;
    if kind != "merge" {
        return Some(InProgress { kind: kind.into(), theirs: None, head: None, message: String::new() });
    }
    let raw = read_capped(&git_dir.join("MERGE_MSG"), MAX_MSG_FILE).unwrap_or_default();
    let head = read_capped(&git_dir.join("MERGE_HEAD"), 4096).and_then(|s| s.lines().next().map(|l| l.trim().to_string())).filter(|s| !s.is_empty());
    let message = raw.lines().filter(|l| !l.starts_with('#')).collect::<Vec<_>>().join("\n").trim().to_string();
    Some(InProgress { kind: kind.into(), theirs: merged_name(&raw), head, message })
}

/// Ok only while a merge is in progress: during a rebase or cherry-pick
/// "ours" and "theirs" mean other things, so those stay in the terminal.
fn merging(git_dir: &Path) -> Result<(), String> {
    match in_progress(git_dir) {
        Some("merge") => Ok(()),
        Some(k) => Err(format!("A {k} is in progress, not a merge. Finish it in a terminal.")),
        None => Err("No merge is in progress.".into()),
    }
}

/// The checked-out branch (refs/heads/x). A detached HEAD or a branch without commits is refused.
fn head_branch(repo: &Path, env: &[(&str, &str)]) -> Result<String, String> {
    let o = git_env(repo, &["symbolic-ref", "-q", "HEAD"], env).output().map_err(spawn_error)?;
    if o.status.code() == Some(1) {
        return Err("HEAD is detached, so there is no branch to merge into. Switch to a branch first.".into());
    }
    if !o.status.success() {
        return Err(git_error(&String::from_utf8_lossy(&o.stderr), o.status.code(), "git symbolic-ref"));
    }
    let head = String::from_utf8_lossy(&o.stdout).trim().to_string();
    let Some(name) = head.strip_prefix("refs/heads/") else {
        return Err(format!("HEAD points to {head}, which is not a branch."));
    };
    if rev(repo, &head, env).is_none() {
        return Err(format!("{name} has no commits yet."));
    }
    Ok(head)
}

/// The two sides for messages: the checked-out branch and what is merged.
fn names(repo: &Path, git_dir: &Path, env: &[(&str, &str)]) -> (String, String) {
    let ours = head_branch(repo, env).ok().map(|h| h["refs/heads/".len()..].to_string()).unwrap_or_else(|| "HEAD".into());
    let theirs = read_capped(&git_dir.join("MERGE_MSG"), MAX_MSG_FILE).and_then(|m| merged_name(&m)).unwrap_or_else(|| "the merged branch".into());
    (ours, theirs)
}

/// Changes to tracked files, staged or not (untracked files do not count),
/// read as work_status does: without refreshing the index or starting a monitor.
fn has_changes(repo: &Path, env: &[(&str, &str)]) -> Result<bool, String> {
    let mut cmd = git_env(repo, &["-c", "core.fsmonitor=false", "status", "--porcelain=v2", "-z", "--untracked-files=no", "--ignore-submodules=dirty"], env);
    cmd.env("GIT_OPTIONAL_LOCKS", "0");
    let out = cmd.output().map_err(spawn_error)?;
    if !out.status.success() {
        return Err(git_error(&String::from_utf8_lossy(&out.stderr), out.status.code(), "git status"));
    }
    Ok(out.stdout.split(|&b| b == 0).any(|r| matches!(r.first(), Some(b'1' | b'2' | b'u'))))
}

/// The blob of stage 1 (base), 2 (ours) and 3 (theirs) of a conflicted
/// path, when that stage exists.
pub(crate) type Stages = [Option<String>; 3];

/// Conflicted paths (`ls-files -u`) with their stages. `file` limits it to
/// one path, matched literally.
pub(crate) fn unmerged(repo: &Path, file: Option<&str>, env: &[(&str, &str)]) -> Result<Vec<(String, Stages)>, String> {
    let mut args = vec!["--literal-pathspecs", "ls-files", "-u", "-z"];
    if let Some(f) = file {
        args.extend(["--", f]);
    }
    let out = git_env(repo, &args, env).output().map_err(spawn_error)?;
    if !out.status.success() {
        return Err(git_error(&String::from_utf8_lossy(&out.stderr), out.status.code(), "git ls-files"));
    }
    let mut list: Vec<(String, Stages)> = Vec::new();
    // "mode sha stage\tpath"
    for rec in out.stdout.split(|&b| b == 0).filter(|r| !r.is_empty()) {
        let rec = String::from_utf8_lossy(rec);
        let Some((meta, path)) = rec.split_once('\t') else { continue };
        let f: Vec<&str> = meta.split(' ').collect();
        let [_, sha, stage] = f[..] else { continue };
        let Some(i) = stage.parse::<usize>().ok().filter(|s| (1..=3).contains(s)) else { continue };
        let at = match list.iter().position(|(p, _)| p == path) {
            Some(at) => at,
            None => {
                list.push((path.to_string(), [None, None, None]));
                list.len() - 1
            }
        };
        list[at].1[i - 1] = Some(sha.to_string());
    }
    Ok(list)
}

/// The work tree copy of a conflicted file.
#[derive(Debug, PartialEq)]
enum Copy {
    Gone,
    /// Text that still has conflict markers.
    Markers,
    /// Text without markers: fixed by hand, maybe.
    Plain,
    /// A regular file with a NUL in its first 8000 bytes.
    Binary,
    /// A link, a folder, too big, outside the work tree or unreadable.
    Other,
}

/// Read through the same path checks as an untracked file; links are not followed.
fn copy_of(root: &Path, rel: &str) -> Copy {
    let Ok(p) = worktree_path(root, rel) else { return Copy::Other };
    let meta = match std::fs::symlink_metadata(&p) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Copy::Gone,
        Err(_) => return Copy::Other,
    };
    if !meta.is_file() || meta.len() > MAX_SCAN {
        return Copy::Other;
    }
    let inside = match (p.canonicalize(), root.canonicalize()) {
        (Ok(f), Ok(r)) => f.starts_with(r),
        _ => false,
    };
    let Some(bytes) = inside.then(|| std::fs::read(&p).ok()).flatten() else { return Copy::Other };
    if bytes.iter().take(8000).any(|&b| b == 0) {
        return Copy::Binary;
    }
    let marker = |l: &[u8]| l.starts_with(b"<<<<<<<") || l.starts_with(b">>>>>>>");
    if bytes.split(|&b| b == b'\n').any(marker) { Copy::Markers } else { Copy::Plain }
}

/// The work tree file is still the blob `sha` (as git left it), through the
/// clean filters git itself would use.
fn untouched(repo: &Path, file: &str, sha: &str, env: &[(&str, &str)]) -> bool {
    git_env(repo, &["hash-object", "--", file], env).output().is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == sha)
}

/// The name to give `git merge`: the short one, so git writes its usual
/// message ("Merge branch 'feat'", not 'refs/heads/feat'), but only when git
/// reads it as this very ref (a tag "feat" or a local branch "origin/x" would
/// come first); else the full one.
fn merge_name<'a>(repo: &Path, target: &'a str, short: &'a str, env: &[(&str, &str)]) -> &'a str {
    let same = !short.starts_with('-')
        && git_env(repo, &["rev-parse", "--symbolic-full-name", short], env)
            .output()
            .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == target);
    if same { short } else { target }
}

fn trust(top: &str, op: &str, o: &OpCtx) -> Result<(), (String, bool)> {
    let repo = Path::new(top);
    let entries = read_trust_config(repo, o.cx.env).map_err(|e| (format!("Could not check this repository's config, so nothing was changed: {e}"), false))?;
    trust_gate(top, op, &assess(repo, &entries, o.cx.env), None, o.cx.store, o.cx.store_lock, o.cx.trust)
}

/// Merges `target` (refs/heads/x or refs/remotes/<remote>/x) into the
/// checked-out branch of `top`. The caller holds the repo's RepoLock.
pub(crate) fn merge_in(top: &str, target: &str, o: &OpCtx) -> GitResult {
    let repo = Path::new(top);
    let cx = &o.cx;
    let refused = |summary: String, cancelled: bool| GitResult::not_run(format!("git merge ({})", sanitize(target, 120)), summary, cancelled);

    // 1. Where to merge, and what: refused before any question.
    let head = match head_branch(repo, cx.env) {
        Ok(h) => h,
        Err(e) => return refused(e, false),
    };
    let name = &head["refs/heads/".len()..];
    if let Some(k) = in_progress(o.git_dir) {
        return refused(format!("A {k} is already in progress. Finish or abort it first."), false);
    }
    let (ns, short) = match (target.strip_prefix("refs/heads/"), target.strip_prefix("refs/remotes/")) {
        (Some(s), _) => ("refs/heads/", s),
        (_, Some(s)) => ("refs/remotes/", s),
        _ => return refused(format!("Not a branch: {}", sanitize(target, 120)), false),
    };
    if short.is_empty() || short == "HEAD" || short.ends_with("/HEAD") {
        return refused(format!("Not a branch: {}", sanitize(target, 120)), false);
    }
    // Byte for byte (refedit's exact): on Windows git opens a loose ref file
    // whatever the letter case, so "Feat" must not stand for "feat".
    let tip = match exact(repo, ns, short, cx.env) {
        Ok(Some(t)) => t,
        Ok(None) => return refused(format!("Branch {short} does not exist."), false),
        Err(e) => return refused(format!("Could not read the branches: {e}"), false),
    };
    match case_sibling(repo, ns, short, cx.env) {
        Ok(None) => {}
        Ok(Some(other)) => return refused(format!(
            "{short} and {other} differ only in letter case. Windows stores both as one file, so git could merge the wrong one; nothing was merged."
        ), false),
        Err(e) => return refused(format!("Could not read the branches: {e}"), false),
    }
    if ns == "refs/heads/" && fold_case(short) == fold_case(name) {
        return refused(format!("{short} is the checked-out branch."), false);
    }
    if is_ancestor(repo, &tip, &head, cx.env) {
        let summary = format!("{name} already contains {short}; there is nothing to merge.");
        return GitResult { ok: true, ..GitResult::not_run("(no git command needed)".into(), summary, false) };
    }

    // 2. Trust, then one question, which also stashes uncommitted changes:
    //    an abort after conflicts must not have to untangle them.
    if let Err((summary, cancelled)) = trust(top, "Merge", o) {
        return refused(summary, cancelled);
    }
    let dirty = match has_changes(repo, cx.env) {
        Ok(d) => d,
        Err(e) => return refused(format!("Could not read the uncommitted changes, so nothing was merged: {e}"), false),
    };
    let (s, n) = (sanitize(short, 120), sanitize(name, 120));
    let mut text = format!(
        "Merge {s} into {n}?\n\n{n} gets a merge commit, or moves forward to {s} when it has no commits of its own. If files conflict, the merge stops so you can resolve them in GitKrapao. Nothing is pushed."
    );
    if dirty {
        text += &format!("\n\n{n} has uncommitted changes. They are stashed first (untracked files included), so a merge that stops on conflicts cannot mix them up. Bring them back later from STASHES.");
    }
    if !(o.confirm)(&format!("{s} into {n}"), if dirty { "Stash and merge" } else { "Merge" }, "Cancel", &text) {
        return refused("Merge cancelled.".into(), true);
    }
    let mut steps = Steps::default();
    let mut stashed: Option<String> = None;
    if dirty {
        let message = format!("{STASH_PREFIX}{short} into {name}");
        match steps.run(repo, &["stash", "push", "--include-untracked", "-m", &message], cx) {
            Ok(st) if succeeded(&st) => stashed = Some(message),
            Ok(st) => {
                let why = if st.timed_out { "it took too long".into() } else { git_error(&String::from_utf8_lossy(&st.stderr), st.status.and_then(|s| s.code()), "git stash") };
                return steps.result(Some(&st), format!("Could not stash your changes ({why}), so nothing was merged."), false);
            }
            Err(e) => return steps.result(None, e, false),
        }
    }

    // 3. The merge. Off-switches only: no editor, no diffstat (textconv),
    //    no autostash, no gpg (merge.verifySignatures, commit.gpgSign).
    let args = ["merge", "--no-edit", "--no-stat", "--no-autostash", "--no-verify-signatures", "--no-gpg-sign", merge_name(repo, target, short, cx.env)];
    let r = match steps.run_or_stash(repo, &args, &format!("Merging {short} into {name}"), "merge", cx, &mut stashed) {
        Ok(r) => r,
        Err(Stop::Spawn(e)) => return steps.result(None, e, false),
        Err(Stop::Cancelled) => return steps.result(None, "Merge cancelled: your files were left as they are.".into(), true),
        Err(Stop::Stash(st, why)) => return steps.result(Some(&st), format!("Could not stash your changes ({why}), so nothing was merged."), false),
    };
    if succeeded(&r) {
        let summary = if rev(repo, "HEAD", cx.env).as_deref() == Some(tip.as_str()) {
            format!("Fast-forwarded {name} to {short}.")
        } else {
            format!("Merged {short} into {name}.")
        };
        return steps.result(Some(&r), summary + &stash_note(&stashed, false), false);
    }
    if r.timed_out {
        return steps.result(Some(&r), timeout_text("Merging") + &stash_note(&stashed, true), false);
    }
    if in_progress(o.git_dir) == Some("merge") {
        let n = unmerged(repo, None, cx.env).map(|l| l.len()).unwrap_or(0);
        let files = if n == 1 { "1 file has a conflict".to_string() } else { format!("{n} files have conflicts") };
        return steps.result(Some(&r), format!(
            "Merging {short} into {name} stopped: {files}. Resolve them in the WIP row, then commit the merge (or abort it).{}",
            stash_note(&stashed, true)
        ), false);
    }
    let why = git_error(&String::from_utf8_lossy(&r.stderr), r.status.and_then(|s| s.code()), "git merge");
    steps.result(Some(&r), why + &stash_note(&stashed, true), false)
}

/// Resolves one conflicted `file` of the merge in progress. `how`: "ours"
/// or "theirs" keeps that side (deletes the file when that side deleted
/// it); "resolved" takes the work tree copy as it is (fixed in an editor).
pub(crate) fn resolve_in(top: &str, file: &str, how: &str, o: &OpCtx) -> GitResult {
    let repo = Path::new(top);
    let cx = &o.cx;
    let shown = sanitize(file, 200);
    let refused = |summary: String, cancelled: bool| GitResult::not_run(format!("git add -- {shown}"), summary, cancelled);
    if let Err(e) = merging(o.git_dir) {
        return refused(e, false);
    }
    if !matches!(how, "ours" | "theirs" | "resolved") {
        return refused(format!("Unknown choice: {}", sanitize(how, 40)), false);
    }
    // Only a path git lists as conflicted, byte for byte.
    let stages = match unmerged(repo, Some(file), cx.env) {
        Ok(list) => list.into_iter().find(|(p, _)| p == file).map(|(_, s)| s),
        Err(e) => return refused(format!("Could not read the conflicts: {e}"), false),
    };
    let Some([_, mine, theirs_blob]) = stages else {
        return refused(format!("{shown} has no conflict."), false);
    };
    let (ours, theirs) = names(repo, o.git_dir, cx.env);
    if let Err((summary, cancelled)) = trust(top, "Resolve conflict", o) {
        return refused(summary, cancelled);
    }

    enum Act<'a> { Take(&'a str), Remove, Add }
    let copy = copy_of(repo, file);
    let (act, done, side) = match how {
        "ours" if mine.is_some() => (Act::Take("--ours"), format!("{file}: kept the version from {ours}."), &ours),
        "ours" => (Act::Remove, format!("{file}: deleted, as on {ours}."), &ours),
        "theirs" if theirs_blob.is_some() => (Act::Take("--theirs"), format!("{file}: took the version from {theirs}."), &theirs),
        "theirs" => (Act::Remove, format!("{file}: deleted, as on {theirs}."), &theirs),
        _ if copy == Copy::Gone => (Act::Remove, format!("{file}: marked as resolved (deleted)."), &ours),
        _ => (Act::Add, format!("{file}: marked as resolved."), &ours),
    };

    // Ask before work tree edits would be lost.
    let ask = |ok: &str, text: String| (o.confirm)(&format!("{}?", sanitize(file, 80)), ok, "Cancel", &text);
    let side_s = sanitize(side, 120);
    let go = match (&act, &copy) {
        // Both sides have the file and git's markers are gone: fixed by hand, maybe.
        (Act::Take(_), Copy::Plain) if mine.is_some() && theirs_blob.is_some() => ask(&format!("Use {side_s}"), format!(
            "{shown} has no conflict markers left, so it may have been fixed by hand. Replace it with the version from {side_s}? Changes made to it since the merge started are lost."
        )),
        // Deleting the copy git left from the other side, edited since.
        (Act::Remove, c) if *c != Copy::Gone => {
            let left = if how == "ours" { &theirs_blob } else { &mine };
            let same = left.as_deref().is_some_and(|sha| matches!(c, Copy::Markers | Copy::Plain | Copy::Binary) && untouched(repo, file, sha, cx.env));
            same || ask("Delete", format!("{shown} was changed since the merge started. Delete it, as on {side_s}? Those changes are lost."))
        }
        (Act::Add, Copy::Markers) => ask("Mark resolved", format!(
            "{shown} still has conflict markers (lines that start with <<<<<<< or >>>>>>>). Mark it resolved anyway?"
        )),
        _ => true,
    };
    if !go {
        return refused(format!("{shown} was left as it is."), true);
    }

    let mut steps = Steps::default();
    let mut run = |args: &[&str]| steps.run(repo, &[&["--literal-pathspecs"][..], args, &["--", file]].concat(), cx);
    let r = match act {
        Act::Take(which) => run(&["checkout", which]).and_then(|r| if succeeded(&r) { run(&["add"]) } else { Ok(r) }),
        Act::Remove => run(&["rm", "-q"]),
        Act::Add => run(&["add"]),
    };
    match r {
        Ok(r) if succeeded(&r) => steps.result(Some(&r), done, false),
        Ok(r) => {
            let why = if r.timed_out { timeout_text("Resolving") } else { git_error(&String::from_utf8_lossy(&r.stderr), r.status.and_then(|s| s.code()), "git") };
            steps.result(Some(&r), why, false)
        }
        Err(e) => steps.result(None, e, false),
    }
}

/// Commits the merge in progress with `message`, once no file is in conflict.
pub(crate) fn commit_merge_in(top: &str, message: &str, o: &OpCtx) -> GitResult {
    let repo = Path::new(top);
    let cx = &o.cx;
    let refused = |summary: String, cancelled: bool| GitResult::not_run("git commit (merge)".into(), summary, cancelled);
    if let Err(e) = merging(o.git_dir) {
        return refused(e, false);
    }
    let msg = message.trim();
    if msg.is_empty() {
        return refused("Write a commit message first.".into(), false);
    }
    if msg.encode_utf16().count() > MAX_MESSAGE {
        return refused(format!("The message is longer than {MAX_MESSAGE} characters."), false);
    }
    match unmerged(repo, None, cx.env) {
        Ok(l) if l.is_empty() => {}
        Ok(l) => return refused(format!("{} still {} conflicts. Resolve {} first.",
            if l.len() == 1 { "1 file".to_string() } else { format!("{} files", l.len()) },
            if l.len() == 1 { "has" } else { "have" },
            if l.len() == 1 { "it" } else { "them" }), false),
        Err(e) => return refused(format!("Could not read the conflicts: {e}"), false),
    }
    let (ours, theirs) = names(repo, o.git_dir, cx.env);
    if let Err((summary, cancelled)) = trust(top, "Commit merge", o) {
        return refused(summary, cancelled);
    }
    // --no-gpg-sign: commit.gpgSign would run gpg.program; --cleanup=whitespace
    // keeps message lines that start with "#".
    let mut steps = Steps::default();
    let r = match steps.run(repo, &["commit", "--no-gpg-sign", "--cleanup=whitespace", "-m", msg], cx) {
        Ok(r) => r,
        Err(e) => return steps.result(None, e, false),
    };
    if !succeeded(&r) {
        let why = if r.timed_out { timeout_text("Committing") } else { git_error(&String::from_utf8_lossy(&r.stderr), r.status.and_then(|s| s.code()), "git commit") };
        return steps.result(Some(&r), why, false);
    }
    let sha = rev(repo, "HEAD", cx.env).unwrap_or_default();
    steps.result(Some(&r), format!("Committed the merge of {theirs} into {ours} ({}).", &sha[..sha.len().min(7)]), false)
}

/// Aborts the merge in progress (`git merge --abort`), after asking.
pub(crate) fn abort_merge_in(top: &str, o: &OpCtx) -> GitResult {
    let repo = Path::new(top);
    let cx = &o.cx;
    let refused = |summary: String, cancelled: bool| GitResult::not_run("git merge --abort".into(), summary, cancelled);
    if let Err(e) = merging(o.git_dir) {
        return refused(e, false);
    }
    let (ours, theirs) = names(repo, o.git_dir, cx.env);
    if let Err((summary, cancelled)) = trust(top, "Abort merge", o) {
        return refused(summary, cancelled);
    }
    let (t, n) = (sanitize(&theirs, 120), sanitize(&ours, 120));
    let text = format!(
        "Abort merging {t} into {n}?\n\n{n} and its files go back to how they were before the merge. Conflict resolutions and other changes made since it started are lost."
    );
    if !(o.confirm)(&format!("abort merging {t}?"), "Abort merge", "Keep merging", &text) {
        return refused("The merge goes on.".into(), true);
    }
    let mut steps = Steps::default();
    let r = match steps.run(repo, &["merge", "--abort"], cx) {
        Ok(r) => r,
        Err(e) => return steps.result(None, e, false),
    };
    if !succeeded(&r) {
        let why = if r.timed_out { timeout_text("Aborting") } else { git_error(&String::from_utf8_lossy(&r.stderr), r.status.and_then(|s| s.code()), "git merge --abort") };
        return steps.result(Some(&r), why, false);
    }
    // The stash made before this merge is still on top: say where the work is.
    let top_stash = git_env(repo, &["stash", "list", "-n", "1", "--format=%gs"], cx.env)
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_default();
    let note = if top_stash.contains(&format!("{STASH_PREFIX}{theirs} into {ours}")) {
        " Your changes from before the merge are in stash@{0}."
    } else {
        ""
    };
    steps.result(Some(&r), format!("Aborted the merge; {ours} is as it was before.{note}"), false)
}

/// Merges `target` (a full branch ref) into the checked-out branch. Err only
/// for "busy" or a path that is not a repository; every other outcome is a
/// GitResult for the output log.
#[tauri::command]
pub(crate) async fn merge_branch(app: tauri::AppHandle, path: String, target: String, state: State<'_, AppState>) -> Result<GitResult, String> {
    run_op_as(app, state, "Merge", "Stash and merge", path, move |top, o| merge_in(top, &target, o)).await
}

/// how: "ours", "theirs" or "resolved". Errors as for merge_branch.
#[tauri::command]
pub(crate) async fn resolve_conflict(app: tauri::AppHandle, path: String, file: String, how: String, state: State<'_, AppState>) -> Result<GitResult, String> {
    run_op(app, state, "Resolve conflict", path, move |top, o| resolve_in(top, &file, &how, o)).await
}

/// Errors as for merge_branch.
#[tauri::command]
pub(crate) async fn commit_merge(app: tauri::AppHandle, path: String, message: String, state: State<'_, AppState>) -> Result<GitResult, String> {
    run_op(app, state, "Commit merge", path, move |top, o| commit_merge_in(top, &message, o)).await
}

/// Errors as for merge_branch.
#[tauri::command]
pub(crate) async fn abort_merge(app: tauri::AppHandle, path: String, state: State<'_, AppState>) -> Result<GitResult, String> {
    run_op(app, state, "Abort merge", path, abort_merge_in).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refedit::UndoStore;
    use crate::testutil::Fixture;

    const MERGE: &str = "git merge --no-edit --no-stat --no-autostash --no-verify-signatures --no-gpg-sign";

    impl Fixture {
        fn merge(&self, target: &str) -> GitResult {
            self.op(&UndoStore::default(), "k", |o| merge_in(&self.top(), target, o))
        }
        fn resolve(&self, file: &str, how: &str) -> GitResult {
            self.op(&UndoStore::default(), "k", |o| resolve_in(&self.top(), file, how, o))
        }
        fn commit_merge(&self, message: &str) -> GitResult {
            self.op(&UndoStore::default(), "k", |o| commit_merge_in(&self.top(), message, o))
        }
        fn abort_merge(&self) -> GitResult {
            self.op(&UndoStore::default(), "k", |o| abort_merge_in(&self.top(), o))
        }
        /// A branch `name` off main with one commit writing (or, with None, deleting) files; main stays checked out.
        fn branch_with(&self, name: &str, files: &[(&str, Option<&str>)]) -> String {
            self.git(&["switch", "-q", "-c", name, "main"]);
            for (file, body) in files {
                match body {
                    Some(b) => self.write(file, b),
                    None => { self.git(&["rm", "-q", "--", file]); }
                }
            }
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", &format!("{name} work")]);
            let tip = self.sha("HEAD");
            self.git(&["switch", "-q", "main"]);
            tip
        }
        /// main's own commit, as `branch_with` does.
        fn on_main(&self, files: &[(&str, Option<&str>)]) {
            for (file, body) in files {
                match body {
                    Some(b) => self.write(file, b),
                    None => { self.git(&["rm", "-q", "--", file]); }
                }
            }
            self.git(&["add", "-A"]);
            self.git(&["commit", "-q", "-m", "main work"]);
        }
        fn merging(&self) -> bool { self.repo().join(".git").join("MERGE_HEAD").exists() }
        fn conflicts(&self) -> Vec<String> {
            unmerged(&self.repo(), None, &self.env()).unwrap().into_iter().map(|(p, _)| p).collect()
        }
    }

    // A fast-forward when main has nothing of its own, else a merge commit;
    // one question first; merged already: nothing asked or run.
    #[test]
    fn merges_and_fast_forwards() {
        let f = Fixture::new("merge-basic");
        let feat = f.branch_with("feat", &[("b.txt", Some("b\n"))]);
        let r = f.merge("refs/heads/feat");
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Fast-forwarded main to feat.");
        assert_eq!(r.command, format!("{MERGE} feat"));
        assert_eq!(f.sha("HEAD"), feat);
        let q = f.confirms.borrow()[0].clone();
        assert!(q.tail == "feat into main" && q.ok == "Merge" && q.text.starts_with("Merge feat into main?") && q.text.contains("Nothing is pushed"), "{q:?}");

        f.branch_with("side", &[("c.txt", Some("c\n"))]);
        f.on_main(&[("d.txt", Some("d\n"))]);
        let r = f.merge("refs/heads/side");
        assert!(r.ok && r.summary == "Merged side into main.", "{}: {}", r.summary, r.stderr);
        assert_eq!(f.git(&["log", "-1", "--format=%P"]).split(' ').count(), 2, "a merge commit");
        assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Merge branch 'side'");
        assert_eq!(f.read("c.txt"), "c\n");

        let asked = f.confirms.borrow().len();
        let r = f.merge("refs/heads/side");
        assert!(r.ok && r.summary == "main already contains side; there is nothing to merge." && r.exit_code.is_none(), "{}", r.summary);
        assert_eq!(f.confirms.borrow().len(), asked, "nothing asked");
        assert!(f.trusted.borrow().is_empty(), "a repo with nothing to run asks nothing");
    }

    // A tag of the same name comes first when git reads "feat": the branch
    // is then named in full, and the branch is what gets merged.
    #[test]
    fn a_tag_of_the_same_name_does_not_win() {
        let f = Fixture::new("merge-ambiguous");
        let feat = f.branch_with("feat", &[("b.txt", Some("b\n"))]);
        f.git(&["tag", "feat", "main"]);
        f.on_main(&[("c.txt", Some("c\n"))]);
        let r = f.merge("refs/heads/feat");
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.command, format!("{MERGE} refs/heads/feat"));
        assert!(f.git(&["log", "-1", "--format=%P"]).ends_with(&feat), "the branch, not the tag");
    }

    // A remote-tracking branch is merged under its own name.
    #[test]
    fn merges_a_remote_branch() {
        let f = Fixture::new("merge-remote");
        f.bare_origin();
        let tip = f.branch_with("rem", &[("r.txt", Some("r\n"))]);
        f.git(&["push", "-q", "origin", "rem"]);
        f.git(&["branch", "-q", "-D", "rem"]);
        f.on_main(&[("m.txt", Some("m\n"))]);
        let r = f.merge("refs/remotes/origin/rem");
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Merged origin/rem into main.");
        assert_eq!(f.git(&["log", "-1", "--format=%s"]), "Merge remote-tracking branch 'origin/rem'");
        assert!(f.git(&["log", "-1", "--format=%P"]).ends_with(&tip));
    }

    // Detached, unborn, not a branch, missing, the branch itself (any letter
    // case) or another operation in progress: refused before any question.
    #[test]
    fn refuses_before_asking_anything() {
        let f = Fixture::new("merge-refuse");
        f.branch_with("feat", &[("b.txt", Some("b\n"))]);
        f.git(&["tag", "v1", "feat"]);
        for t in ["refs/tags/v1", "HEAD", "refs/heads/nope", "refs/heads/Feat", "refs/remotes/origin/HEAD", "feat", "--abort", "refs/heads/main", "refs/heads/MAIN"] {
            let r = f.merge(t);
            assert!(!r.ok && !r.cancelled && r.exit_code.is_none() && !r.summary.is_empty(), "{t}: {}", r.summary);
        }
        assert!(f.merge("refs/heads/main").summary.contains("is the checked-out branch"));
        f.git(&["switch", "-q", "--detach"]);
        assert!(f.merge("refs/heads/feat").summary.starts_with("HEAD is detached"));
        f.git(&["switch", "-q", "--orphan", "fresh"]);
        assert!(f.merge("refs/heads/feat").summary.contains("has no commits yet"));
        f.git(&["switch", "-q", "-f", "main"]);
        // A cherry-pick that stopped on a conflict.
        f.branch_with("pick", &[("a.txt", Some("pick\n"))]);
        f.on_main(&[("a.txt", Some("main\n"))]);
        assert!(f.fails(&["cherry-pick", "pick"]));
        let r = f.merge("refs/heads/feat");
        assert!(!r.ok && r.summary == "A cherry-pick is already in progress. Finish or abort it first.", "{}", r.summary);
        let r = f.resolve("a.txt", "ours");
        assert!(!r.ok && r.summary.starts_with("A cherry-pick is in progress, not a merge"), "ours and theirs are swapped there: {}", r.summary);
        assert!(f.confirms.borrow().is_empty() && f.trusted.borrow().is_empty(), "nothing asked");
        assert!(f.git(&["log", "-1", "--format=%P"]).split(' ').count() == 1, "nothing merged");
    }

    // Uncommitted changes are stashed first, with the same question; Cancel
    // leaves everything as it was.
    #[test]
    fn stashes_uncommitted_changes_first() {
        let f = Fixture::new("merge-dirty");
        f.branch_with("feat", &[("b.txt", Some("b\n"))]);
        f.on_main(&[("c.txt", Some("c\n"))]);
        let head = f.sha("HEAD");
        f.write("a.txt", "my edit\n");
        f.write("u.txt", "untracked\n");
        f.answers.borrow_mut().push_back(false);
        let r = f.merge("refs/heads/feat");
        assert!(!r.ok && r.cancelled && r.summary == "Merge cancelled.", "{}", r.summary);
        let q = f.confirms.borrow()[0].clone();
        assert!(q.ok == "Stash and merge" && q.text.contains("main has uncommitted changes. They are stashed first"), "{q:?}");
        assert_eq!(f.sha("HEAD"), head);
        assert_eq!(f.read("a.txt"), "my edit\n");
        assert_eq!(f.git(&["stash", "list"]), "");

        let r = f.merge("refs/heads/feat");
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(r.summary.starts_with("Merged feat into main. Your uncommitted changes are in stash@{0}"), "{}", r.summary);
        assert!(r.command.starts_with("git stash push --include-untracked -m GitKrapao: before merging feat into main && git merge"), "{}", r.command);
        assert_eq!(f.git(&["show", "stash@{0}:a.txt"]), "my edit");
        assert_eq!(f.git(&["show", "stash@{0}^3:u.txt"]), "untracked");
        assert_eq!(f.read("a.txt"), "two\n", "the work tree is the merge's");
    }

    // Conflicts stop the merge for the app to finish: each file resolved by
    // keeping one side (or its deletion), then the merge is committed.
    #[test]
    fn resolves_conflicts_and_commits() {
        let f = Fixture::new("merge-conflict");
        f.write("d.txt", "d\n");
        f.write("g.txt", "g\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-q", "-m", "more"]);
        let feat = f.branch_with("feat", &[("a.txt", Some("FEAT\n")), ("d.txt", Some("feat edit\n")), ("g.txt", None), ("ไฟล์ ก.txt", Some("ก feat\n"))]);
        f.on_main(&[("a.txt", Some("MAIN\n")), ("d.txt", None), ("g.txt", Some("main edit\n")), ("ไฟล์ ก.txt", Some("ก main\n"))]);
        let head = f.sha("HEAD");
        let r = f.merge("refs/heads/feat");
        assert!(!r.ok && !r.cancelled && r.exit_code == Some(1), "{}", r.summary);
        assert_eq!(r.summary, "Merging feat into main stopped: 4 files have conflicts. Resolve them in the WIP row, then commit the merge (or abort it).");
        assert!(f.merging());
        let ip = read_in_progress(&f.repo().join(".git")).unwrap();
        assert_eq!((ip.kind.as_str(), ip.theirs.as_deref(), ip.head.as_deref(), ip.message.as_str()), ("merge", Some("feat"), Some(feat.as_str()), "Merge branch 'feat'"));

        let r = f.commit_merge("Merge feat");
        assert!(!r.ok && r.summary == "4 files still have conflicts. Resolve them first.", "{}", r.summary);

        // Both sides changed it, markers in place: no question.
        let r = f.resolve("a.txt", "ours");
        assert!(r.ok && r.summary == "a.txt: kept the version from main.", "{}: {}", r.summary, r.stderr);
        assert_eq!(f.read("a.txt"), "MAIN\n");
        assert_eq!(r.command, "git --literal-pathspecs checkout --ours -- a.txt && git --literal-pathspecs add -- a.txt");
        let r = f.resolve("ไฟล์ ก.txt", "theirs");
        assert!(r.ok && r.summary == "ไฟล์ ก.txt: took the version from feat.", "{}", r.summary);
        assert_eq!(f.read("ไฟล์ ก.txt"), "ก feat\n");
        // main deleted d.txt, feat changed it: take feat's copy.
        let r = f.resolve("d.txt", "theirs");
        assert!(r.ok && f.read("d.txt") == "feat edit\n", "{}", r.summary);
        // feat deleted g.txt, main changed it: delete it, as on feat (the copy is untouched: no question).
        let r = f.resolve("g.txt", "theirs");
        assert!(r.ok && r.summary == "g.txt: deleted, as on feat." && !f.repo().join("g.txt").exists(), "{}", r.summary);
        assert!(f.confirms.borrow().len() == 1, "only the merge itself was asked: {:?}", f.confirms.borrow());
        assert!(f.conflicts().is_empty());

        let r = f.resolve("a.txt", "theirs");
        assert!(!r.ok && r.summary == "a.txt has no conflict.", "{}", r.summary);
        assert!(!f.commit_merge("  \n ").ok, "an empty message is refused");
        let r = f.commit_merge("Merge feat\n\n#123: kept main's a.txt");
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(r.summary.starts_with("Committed the merge of feat into main ("), "{}", r.summary);
        assert!(!f.merging());
        assert_eq!(f.git(&["log", "-1", "--format=%P"]), format!("{head} {feat}"));
        assert_eq!(f.git(&["log", "-1", "--format=%B"]), "Merge feat\n\n#123: kept main's a.txt", "the message as written, # lines included");
    }

    // Choosing a side over a copy fixed by hand, or marking a copy with
    // markers resolved, is asked first; Cancel changes nothing.
    #[test]
    fn asks_before_losing_hand_edits() {
        let f = Fixture::new("merge-hand");
        f.write("b.txt", "base\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-q", "-m", "b"]);
        f.branch_with("feat", &[("a.txt", Some("FEAT\n")), ("b.txt", Some("b feat\n"))]);
        f.on_main(&[("a.txt", Some("MAIN\n")), ("b.txt", Some("b main\n"))]);
        assert!(!f.merge("refs/heads/feat").ok);
        let base = f.confirms.borrow().len();

        f.write("a.txt", "fixed by hand\n");
        f.answers.borrow_mut().push_back(false);
        let r = f.resolve("a.txt", "theirs");
        assert!(!r.ok && r.cancelled && r.summary == "a.txt was left as it is.", "{}", r.summary);
        let q = f.confirms.borrow()[base].clone();
        assert!(q.ok == "Use feat" && q.text.contains("no conflict markers left"), "{q:?}");
        assert_eq!(f.read("a.txt"), "fixed by hand\n");
        assert_eq!(f.conflicts().len(), 2);
        let r = f.resolve("a.txt", "resolved");
        assert!(r.ok && r.summary == "a.txt: marked as resolved.", "{}", r.summary);
        assert_eq!(f.confirms.borrow().len(), base + 1, "no markers: nothing asked");
        assert_eq!(f.git(&["show", ":a.txt"]), "fixed by hand");

        assert!(f.read("b.txt").contains("<<<<<<<"));
        f.answers.borrow_mut().push_back(false);
        assert!(f.resolve("b.txt", "resolved").cancelled);
        assert!(f.confirms.borrow()[base + 1].text.contains("still has conflict markers"));
        assert_eq!(f.conflicts(), vec!["b.txt".to_string()]);
        assert!(f.resolve("b.txt", "resolved").ok, "asked again, OK this time");
        assert!(f.conflicts().is_empty());
    }

    // A deletion over a copy changed since the merge started is asked.
    #[test]
    fn asks_before_deleting_an_edited_copy() {
        let f = Fixture::new("merge-delete");
        f.write("d.txt", "d\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-q", "-m", "d"]);
        f.branch_with("feat", &[("d.txt", Some("feat edit\n"))]);
        f.on_main(&[("d.txt", None)]);
        assert!(!f.merge("refs/heads/feat").ok);
        let base = f.confirms.borrow().len();
        f.write("d.txt", "feat edit, and mine\n");
        f.answers.borrow_mut().push_back(false);
        let r = f.resolve("d.txt", "ours");
        assert!(r.cancelled && f.read("d.txt") == "feat edit, and mine\n", "{}", r.summary);
        assert!(f.confirms.borrow()[base].text.contains("was changed since the merge started"));
        let r = f.resolve("d.txt", "ours");
        assert!(r.ok && r.summary == "d.txt: deleted, as on main." && !f.repo().join("d.txt").exists(), "{}", r.summary);
    }

    // Abort is asked; it brings main back and says where the stash is.
    #[test]
    fn abort_puts_everything_back() {
        let f = Fixture::new("merge-abort");
        f.branch_with("feat", &[("a.txt", Some("FEAT\n"))]);
        f.on_main(&[("a.txt", Some("MAIN\n"))]);
        let head = f.sha("HEAD");
        f.write("c.txt", "untracked\n");
        f.git(&["add", "c.txt"]);
        assert!(!f.merge("refs/heads/feat").ok);
        assert!(f.git(&["stash", "list"]).contains("GitKrapao: before merging feat into main"));
        f.answers.borrow_mut().push_back(false);
        let r = f.abort_merge();
        assert!(r.cancelled && f.merging(), "{}", r.summary);
        let q = f.confirms.borrow().last().unwrap().clone();
        assert!(q.tail == "abort merging feat?" && q.ok == "Abort merge" && q.cancel == "Keep merging", "{q:?}");
        let r = f.abort_merge();
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert_eq!(r.summary, "Aborted the merge; main is as it was before. Your changes from before the merge are in stash@{0}.");
        assert!(!f.merging());
        assert_eq!(f.sha("HEAD"), head);
        assert_eq!(f.read("a.txt"), "MAIN\n");
        for r in [f.abort_merge(), f.commit_merge("x"), f.resolve("a.txt", "ours")] {
            assert!(!r.ok && r.summary == "No merge is in progress.", "{}", r.summary);
        }
    }

    // merge.verifySignatures and commit.gpgSign would run gpg.program (the
    // repo's own config names it): neither the merge nor its commit does.
    #[test]
    fn never_runs_gpg() {
        let f = Fixture::new("merge-gpg");
        let marker = f.dir.join("gpg-ran").to_string_lossy().replace('\\', "/");
        let gpg = f.dir.join("gpg.sh");
        std::fs::write(&gpg, format!("#!/bin/sh\ntouch '{marker}'\nexit 1\n")).unwrap();
        let program = gpg.to_string_lossy().replace('\\', "/");
        f.branch_with("feat", &[("b.txt", Some("b\n"))]);
        f.branch_with("clash", &[("a.txt", Some("CLASH\n"))]);
        f.on_main(&[("a.txt", Some("MAIN\n"))]);
        for (k, v) in [("merge.verifySignatures", "true"), ("commit.gpgSign", "true"), ("gpg.program", program.as_str())] {
            f.git(&["config", k, v]);
        }
        assert!(f.fails(&["commit", "--allow-empty", "-m", "signed?"]), "the setup signs a plain commit");
        assert!(Path::new(&marker).exists());
        std::fs::remove_file(&marker).unwrap();

        let r = f.merge("refs/heads/feat");
        assert!(r.ok && r.summary == "Merged feat into main.", "{}: {}", r.summary, r.stderr);
        assert!(!f.merge("refs/heads/clash").ok);
        assert!(f.resolve("a.txt", "theirs").ok);
        let r = f.commit_merge("Merge clash");
        assert!(r.ok, "{}: {}", r.summary, r.stderr);
        assert!(!Path::new(&marker).exists(), "gpg.program never ran");
    }

    // Hooks a merge runs and a merge driver from the repo's own config are
    // part of the trust question, asked before anything runs.
    #[test]
    fn asks_before_running_the_repos_programs() {
        let f = Fixture::new("merge-trust");
        let marker = f.dir.join("driver-ran").to_string_lossy().replace('\\', "/");
        f.write(".gitattributes", "a.txt merge=mine\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-q", "-m", "attributes"]);
        f.branch_with("feat", &[("a.txt", Some("FEAT\n"))]);
        f.on_main(&[("a.txt", Some("MAIN\n"))]);
        f.git(&["config", "merge.mine.driver", &format!("touch '{marker}'; cp %A %A.x; exit 0")]);
        std::fs::write(f.repo().join(".git").join("hooks").join("commit-msg"), "#!/bin/sh\nexit 0\n").unwrap();
        f.trust.set(false);
        let r = f.merge("refs/heads/feat");
        assert!(!r.ok && r.cancelled && r.summary == "Merge cancelled: the repository was not trusted.", "{}", r.summary);
        let t = f.trusted.borrow()[0].clone();
        assert!(t.starts_with("Merge in this repository?") && t.contains("merge.mine.driver") && t.contains("hook commit-msg"), "{t}");
        assert!(f.confirms.borrow().is_empty() && !f.merging() && !Path::new(&marker).exists(), "nothing ran");

        f.trust.set(true);
        let r = f.merge("refs/heads/feat");
        assert!(r.ok, "the driver resolved it: {}: {}", r.summary, r.stderr);
        assert!(Path::new(&marker).exists(), "trusted: the driver runs as in a terminal");
    }

    // A linked worktree keeps its own MERGE_HEAD: its merge state is its own.
    #[test]
    fn a_linked_worktree_merges_on_its_own() {
        let f = Fixture::new("merge-worktree");
        f.branch_with("feat", &[("a.txt", Some("FEAT\n"))]);
        let wt = f.dir.join("wt");
        f.git(&["worktree", "add", "-q", "-b", "other", &wt.to_string_lossy().replace('\\', "/"), "main"]);
        f.git_in(&wt, &["commit", "-q", "--allow-empty", "-m", "own"]);
        std::fs::write(wt.join("a.txt"), "OTHER\n").unwrap();
        f.git_in(&wt, &["commit", "-q", "-am", "other work"]);
        let wt_git = PathBuf::from(f.git_in(&wt, &["rev-parse", "--absolute-git-dir"]));
        let r = f.op_at(&wt_git, &UndoStore::default(), "k", |o| merge_in(&wt.to_string_lossy(), "refs/heads/feat", o));
        assert!(!r.ok && r.summary.starts_with("Merging feat into other stopped: 1 file has a conflict"), "{}", r.summary);
        assert!(read_in_progress(&wt_git).is_some_and(|p| p.kind == "merge"));
        assert!(read_in_progress(&f.repo().join(".git")).is_none(), "the main work tree is not merging");
        let r = f.op_at(&wt_git, &UndoStore::default(), "k", |o| resolve_in(&wt.to_string_lossy(), "a.txt", "theirs", o));
        assert!(r.ok, "{}", r.summary);
        let r = f.op_at(&wt_git, &UndoStore::default(), "k", |o| commit_merge_in(&wt.to_string_lossy(), "Merge feat into other", o));
        assert!(r.ok && r.summary.starts_with("Committed the merge of feat into other"), "{}", r.summary);
    }

    // The conflict diff compares the two sides, or the base with the side
    // that kept the file.
    #[test]
    fn conflict_diff_compares_the_sides() {
        let f = Fixture::new("merge-diff");
        f.write("d.txt", "d\n");
        f.git(&["add", "-A"]);
        f.git(&["commit", "-q", "-m", "d"]);
        f.branch_with("feat", &[("a.txt", Some("FEAT\n")), ("d.txt", Some("feat edit\n"))]);
        f.on_main(&[("a.txt", Some("MAIN\n")), ("d.txt", None)]);
        assert!(!f.merge("refs/heads/feat").ok);
        let p = crate::file_diff_in(&f.repo(), "conflict", None, "a.txt", None, 3).unwrap().patch;
        assert!(p.contains("\n-MAIN\n+FEAT\n") && p.starts_with("diff --git a/a.txt b/a.txt"), "{p}");
        let p = crate::file_diff_in(&f.repo(), "conflict", None, "d.txt", None, 3).unwrap().patch;
        assert!(p.contains("\n-d\n+feat edit\n"), "main deleted it: base against feat: {p}");
        assert!(crate::file_diff_in(&f.repo(), "conflict", None, "nope.txt", None, 3).is_err());
    }

    // A hung step (a slow pre-merge-commit hook) is stopped.
    #[test]
    fn timeout_is_reported() {
        let f = Fixture::new("merge-slow");
        f.branch_with("feat", &[("b.txt", Some("b\n"))]);
        f.on_main(&[("c.txt", Some("c\n"))]);
        std::fs::write(f.repo().join(".git").join("hooks").join("pre-merge-commit"), "#!/bin/sh\nsleep 5\n").unwrap();
        f.limit.set(Duration::from_secs(1));
        let r = f.merge("refs/heads/feat");
        assert!(r.timed_out && !r.ok && r.summary.starts_with("Merging took longer than"), "{}", r.summary);
    }

    #[test]
    fn reads_merge_messages() {
        assert_eq!(merged_name("Merge branch 'feat/x' into dev\n\n# Conflicts:\n"), Some("feat/x".into()));
        assert_eq!(merged_name("Merge remote-tracking branch 'origin/main'"), Some("origin/main".into()));
        assert_eq!(merged_name("Merge commit 'abc123'"), None);
        assert_eq!(merged_name(""), None);
    }
}
