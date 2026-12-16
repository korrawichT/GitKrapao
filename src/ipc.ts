/* Calls into the Rust side. Results are typed by the ts-rs bindings; the
   arguments of each command are written here because they are not structs. */
import type { CommitDetail } from './bindings/CommitDetail';
import type { GitResult } from './bindings/GitResult';
import type { FileDiff } from './bindings/FileDiff';
import type { Page } from './bindings/Page';
import type { PrList } from './bindings/PrList';
import type { RepoInfo } from './bindings/RepoInfo';
import type { Stash } from './bindings/Stash';
import type { StreamInfo } from './bindings/StreamInfo';
import type { SyncInfo } from './bindings/SyncInfo';
import type { Track } from './bindings/Track';
import type { WorkStatus } from './bindings/WorkStatus';

export type DiffKind = 'commit' | 'staged' | 'unstaged' | 'untracked' | 'conflict';
/** A conflicted file: keep our side, their side, or the copy fixed in an editor. */
export type Resolve = 'ours' | 'theirs' | 'resolved';
export interface Commands {
  pick_repo: { args: Record<string, never>; result: RepoInfo | null };
  open_repo: { args: { path: string }; result: RepoInfo };
  start_history: { args: { path: string; hidden: string[]; solo: string[] }; result: StreamInfo };
  /** Stops the history stream unless one newer than gen has started (the UI left the repo). */
  stop_history: { args: { gen: number }; result: null };
  sync_history: { args: { path: string; exclude: string[]; hidden: string[]; solo: string[]; limit: number }; result: SyncInfo };
  history_page: { args: { gen: number; start: number; count: number }; result: Page };
  commit_detail: { args: { path: string; sha: string }; result: CommitDetail };
  work_status: { args: { path: string }; result: WorkStatus };
  file_diff: { args: { path: string; kind: DiffKind; sha: string | null; file: string; oldFile: string | null; context: number }; result: FileDiff };
  list_stashes: { args: { path: string }; result: Stash[] };
  pull_requests: { args: { path: string }; result: PrList };
  open_url: { args: { url: string }; result: null };
  branch_tracking: { args: { path: string }; result: Track[] };
  /** null while an operation (fetch, switch, create) runs in the repo: skip this poll. */
  repo_fingerprint: { args: { path: string }; result: string | null };
  /** Rejects with 'busy' when an operation already runs in the repo. quiet: the fetch on open (never asks; no sign-in prompt). */
  fetch: { args: { path: string; quiet?: boolean }; result: GitResult };
  /** Fetches the upstream's remote, then fast-forwards the checked-out branch. Rejects with 'busy' like fetch. */
  pull: { args: { path: string }; result: GitResult };
  push: { args: { path: string }; result: GitResult };
  list_remotes: { args: { path: string }; result: string[] };
  /** target: refs/heads/x or refs/remotes/<remote>/x. Rejects with 'busy' like fetch. */
  switch_branch: { args: { path: string; target: string }; result: GitResult };
  /** at: a commit hash; checkout: switch to the new branch afterwards. Rejects with 'busy' like fetch. */
  create_branch: { args: { path: string; name: string; at: string; checkout: boolean }; result: GitResult };
  /** at: a commit hash; message: annotated tag, null: lightweight. Rejects with 'busy' like fetch. */
  create_tag: { args: { path: string; name: string; at: string; message: string | null }; result: GitResult };
  /** from, to: short local branch names. Rejects with 'busy' like fetch. */
  rename_branch: { args: { path: string; from: string; to: string }; result: GitResult };
  /** name: a short local branch name. The backend asks before deleting; `deleted` carries the Undo token. */
  delete_branch: { args: { path: string; name: string }; result: GitResult };
  /** name: a short tag name. The backend asks (also about origin); `deleted` carries the Undo token. */
  delete_tag: { args: { path: string; name: string }; result: GitResult };
  /** token: from GitResult.deleted, valid in that repo (lock key) only, once. */
  restore_ref: { args: { path: string; token: number }; result: GitResult };
  /** target: refs/heads/x or refs/remotes/<remote>/x, merged into the checked-out branch. The backend asks first. Rejects with 'busy' like fetch. */
  merge_branch: { args: { path: string; target: string }; result: GitResult };
  /** file: a conflicted path as work_status lists it. Rejects with 'busy' like fetch. */
  resolve_conflict: { args: { path: string; file: string; how: Resolve }; result: GitResult };
  /** Commits the merge in progress once no file is in conflict. Rejects with 'busy' like fetch. */
  commit_merge: { args: { path: string; message: string }; result: GitResult };
  /** The backend asks first. Rejects with 'busy' like fetch. */
  abort_merge: { args: { path: string }; result: GitResult };
}

const core = window.__TAURI__?.core;
/** Desktop (Tauri) when the bridge exists, otherwise plain browser with manual import. */
export const NATIVE = !!core;

export function invoke<K extends keyof Commands>(cmd: K, args: Commands[K]['args']): Promise<Commands[K]['result']> {
  if (!core) return Promise.reject(new Error('Not running in the desktop app'));
  return core.invoke(cmd, args) as Promise<Commands[K]['result']>;
}
