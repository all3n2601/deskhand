# The policy file (v2): capabilities and hot reload (R4.1)

`deskhand mcp` and `deskhand daemon` take `--policy-file <path>`: one JSON object. Version 1 (the file as it was before this
change) has the app rules (`allow`, `deny`), the `ask` rules and the `foreground` rule; version 2 adds the **capability
matrix**. The file is **watched while running**: an edit is applied without a restart, and an edit that is not valid blocks
everything until it is fixed. `deskhand policy explain` and `deskhand policy check` say how a file decides, offline.

The approvals that `ask` leads to, and the other gates (stop, risky gate, budgets, taint guard), are in [trust.md](trust.md).

## The file

```json
{
  "version": 2,
  "allow": ["TextEdit", "Mail", "Notes"],
  "deny": ["Terminal"],
  "ask": { "apps": ["Mail"], "sites": ["bank.example"], "actions": ["type_text"], "risky": true },
  "foreground": "ask",
  "capabilities": {
    "screenshot": "ask",
    "clipboard": "deny",
    "apps": {
      "Mail":     { "input": "deny", "screenshot": "deny" },
      "TextEdit": { "screenshot": "allow" }
    }
  }
}
```

Every key is optional. Anything the build does not understand stops `mcp` or `daemon` before they start (exit 2), with the
reason: an unknown key at any level, a repeated key at any level (a repeated app name in `capabilities.apps` too), a wrong
type, an empty entry, a control character in an app name, an unknown action kind, a site entry that cannot match, a value
that is not `allow`, `ask` or `deny` (they are lower case), `capabilities` in a version 1 file, a version other than 1 or 2,
a per-app `clipboard` entry, an app
entry for an instance whose pid could match no app (a leading zero as in `App#0412`: write `App#412`; a pid too large for one;
digits other than 0-9; the same entries are refused in `--allow`, `--deny` and `--ask`), a file over 256 KiB (`MAX_POLICY_BYTES`, the one limit for every read of the file), a file that
is not UTF-8; and, for a watched file (not with `--no-policy-reload`), one other users could change (see
[who can change the rules](#who-can-change-the-rules)).

## The capabilities

| capability   | what it covers (the engine's tool names) |
|--------------|-------------------------------------------|
| `read`       | reading an app: `read_tree`, `find`, `element_at`, `wait_for`, `watch_events`, `menu_list`, `list_windows`, and in a browser `browser_read`, `browser_tabs`, `browser_form_snapshot`, `browser_frames` |
| `act`        | changing an app through its accessibility interface: `press`, `append_text`, `set_value`, `perform`, `menu_action`, `undo`, `manage_window`, `quit_app`, `launch_app`, `activate_app`, and in a browser `browser_open_tab`, `browser_select_tab`, `browser_navigate`, `browser_handle_dialog`, `browser_request_credentials` and the page writes |
| `input`      | synthesized keyboard and pointer events: `type_text`, `type_secret`, `press_key`, `click_at`, `hover`, `drag`, a pointer `scroll` |
| `foreground` | bringing an app in front: `activate_app`, a `launch_app` or `open_resource` that activates, and a bring-forward under `--foreground allow` or `ask` |
| `screenshot` | pictures of an app: `screenshot`, `zoom`, `ocr`, `browser_screenshot` |
| `clipboard`  | `clipboard_read`, `clipboard_write` (they belong to no app: only the global value applies, and a per-app `clipboard` entry does not load) |
| `files`      | handing files or resources to an app: `open_resource`, `file_picker_state`, `file_picker_choose`, `browser_upload_file` |

Not judged by any capability: `list_apps`, `list_displays`, `doctor`, `metrics`, and giving something up (closing or releasing
the agent's own tab, handing a tab back, asking how a credentials request stands). Nothing is ever held back from giving up.

Each value means:

- `allow`: the capability does not stop it. Every other rule and gate still applies.
- `ask`: it is held for a person's approval, exactly like an `ask` rule (see [trust.md](trust.md#approvals-ask-r41-r42)): with
  nobody connected to approve, it is refused (`approval_denied`).
- `deny`: refused, `policy_blocked`, before it costs a budget token, with the rule in the error's detail.

`read` takes `allow` or `deny` only. A read is not held for approval in this build, and a rule that said `ask` about one must not
silently mean `allow` or `deny`, so a file that says `"read": "ask"` (globally or for an app) does not load.

## Precedence

**Deny beats ask beats allow** between rules of different kinds (the app rules, the capability value, the `ask` lists, the
engine's flags); within the capabilities, a per-app entry replaces the global value (rule 3), so a per-app `allow` can open a
capability the global value denies for other apps. Step by step:

1. A broken policy (one that could not be loaded, see hot reload below) denies every app and every capability.
2. The app rules come first. An app the `deny` list matches, or an app not on a present `allow` list, is refused whatever its
   capabilities say.
3. For one capability of one app: a per-app entry that matches the app **replaces** the global value for that capability, in
   both directions (`"screenshot": "deny"` globally with `"TextEdit": {"screenshot": "allow"}` lets TextEdit be photographed and
   no other app). Several per-app entries match: the strictest. No per-app entry: the global value. No global value: `allow`,
   which is what a version 1 file meant.
4. A call that needs several capabilities gets the strictest of them: `activate_app` needs `act` and `foreground`, an
   `open_resource` that activates needs `files` and `foreground`.
5. The version 1 `ask` rules still apply on top: an `ask.apps` entry asks about everything in that app, `ask.actions` about
   those kinds, `ask.sites` about those sites, `ask.risky` about risky labels. The strictest answer wins.
6. So do the engine's own gates, and a capability `allow` never turns one off: `--clipboard` (off by default: `"clipboard":
   "allow"` does not turn the clipboard on), `--foreground` (the bring-forward rule is the stricter of `--foreground` and the
   `foreground` capability, so `deny` makes it `block`, `ask` makes it `ask`, and `allow` leaves `--foreground` as it is),
   `--upload-dirs`, budgets, the stop, the taint guard and the risky gate.
7. A daemon's session can carry its own allow and deny lists (from the client), and both policies are asked: the stricter
   answer wins. A session cannot add capability rules over the wire; the matrix is the daemon's.

**How per-app entries match an app.** Like the app rules: a `deny` or `ask` entry matches generously (case, a trailing `.app`
or `.exe`, accents, every other name the app goes by, and an entry for one instance `Name#412` also holds the bare name, which
could reach it, but never another instance `Name#901`); an `allow` entry matches strictly (the name asked for and the app's own
name only). Matching too much only refuses or asks too much; allowing stays exact. A request whose app is not known (an
`open_resource` with no app named and no default app the system reports) is refused when any per-app entry exists, since it
cannot be judged against one.

**When it is judged.** An app launched under one name and running under another (`launch_app "Visual Studio Code"` that runs as
`Code`) is judged again by the name it runs under once it runs: `"Code": {"act": "deny"}` refuses that launch. An
`open_resource` or `file_picker_choose` that the `files` capability (or the app rules) refuses is refused before the path is
looked for, so a refusal never says whether a file exists. With no app named, the global value of each capability the open
needs decides up front unless a per-app entry sets that same capability (only then can the default app, known once the
resource is resolved, change the answer; a per-app `foreground` entry does not defer a global `files: deny`). A path that is
not there then goes through everything an existing one does, and is answered `not_found` only at the end: it is shown as the
place it would be (its folders' links followed, as an existing file's are: `/tmp/x` reads `/private/tmp/x` on macOS either
way), judged by its name (a program, a link file or a page by its extension is refused as for an existing one), against the
default app of its kind (looked up by extension when the system has no answer for a file that is not there), through the app
rules, the capabilities, the taint guard and the action budget (a missing probe costs a token), and an `ask` asks first (after
the person's approval, `not_found`).

**Known remaining leak (whether a file exists, nothing of its content).** What only an existing file can show is still judged
on existing files alone: a file whose content is a web page (sniffed from its first bytes, e.g. a page named `notes.txt`) or
that has the execute bit is refused with the default app, and a missing file of that name is not refused for it; and a file
with its own "Open With" app (macOS keeps one per file) is judged against that app, a missing one against its kind's. An agent
can therefore tell such a file exists. The same holds for a path with no extension (or a folder) when no app is named and the
policy names apps: an existing file or folder has a default app the system reports, while for a missing one no kind can be
looked up, so the answer can differ by whether it is there. Name the app to open it in to avoid all of these. An `open_resource` that starts an app under another name is judged again by that
name once it is done, as a launch is: refused when a rule denies it, and `approval_denied` (nothing approved) when one asks. The empty-tree fallback of a read (the text on the window's picture,
read when an app shows no accessibility tree) is a picture, so it needs the `screenshot` capability too, and is skipped with a
note when that is `deny` or `ask`. So is aiming a pointer at a text id from such a read (`o3`): it takes a new picture,
and is refused (`policy_blocked`) when `screenshot` is not `allow` at that moment; a reload also forgets every such id, so
none is aimed at again without a new read. Every picture read made ahead of the hub lock (the read's own fallback, and what a plan or an action reads in advance to
find a pixel id again) asks the same question first, so with `screenshot` at `deny` or `ask` the window is never photographed
and the recogniser never runs, not even for a result that would then be thrown away.

A plan (`plan`, `dry_run`) reads the app and says what it found, so it needs `read` as well as the capabilities of the action:
with `read` denied for the app it is refused (`policy_blocked`) before anything is read. A watch (`watch_events`) is a read
too: it does not start for an app whose `read` is denied, and a reload that denies it (or blocks everything) stops every
running watch of that app at once, written to the audit log as `watch.revoked` under the session that watched.

### Conformance table

Checked by tests on the fake platform (`crates/core/src/caps.rs`, `policy.rs`, `capability_tests.rs`): every pair in each
row, both ways round, and each rule mutation-checked (removed, test fails, restored).

| combination | answer | test |
|---|---|---|
| any two decisions | the stricter: deny > ask > allow | `deny_beats_ask_beats_allow_for_every_pair` |
| global G, per-app A (all 9 pairs), for that app | A | `a_per_app_entry_replaces_the_global_value_in_both_directions_for_every_pair` |
| global G, per-app A, for another app | G | same |
| two matching per-app entries (all 9 pairs) | the stricter (an `allow` entry only where it matches exactly) | `two_matching_per_app_entries_give_the_stricter_for_every_pair` |
| app denied (or off the allow-list) x capability (all 3) | deny | `explain_gives_the_engines_own_answer_over_a_grid_of_policies` (the engine's own calls, compared with `explain`) |
| `ask.apps` / `ask.actions` x capability (all 3) | the stricter of ask and the capability | same |
| capability x `--clipboard off` | deny | `screenshot_clipboard_and_files_are_judged_on_the_request` |
| `foreground` x `--foreground` (deny/allow, ask/allow, allow/block, allow/allow) | block, ask, block, allow | `the_foreground_capability_is_the_stricter_of_it_and_the_foreground_rule` |
| daemon ask x session deny | deny | `a_sessions_own_policy_is_judged_too_and_the_stricter_wins` |
| per-app entry for `Name#412` x request for `Name#412` / `Name#901` / `Name` (deny, ask) | the entry / global / the entry | `a_per_app_entry_for_one_instance_holds_that_instance_and_a_bare_request_never_another_instance` |
| `files` deny x existing or missing path (`open_resource`, `file_picker_choose`) | deny, both alike | `a_files_deny_refuses_an_open_before_the_path_is_looked_for_so_it_never_says_whether_it_exists` |
| launch under name A, per-app entry for its running name B (deny, ask, other app) | deny, ask, allow | `a_launch_under_another_name_is_judged_by_the_capabilities_of_the_name_it_runs_under` |
| `screenshot` deny or ask x empty-tree picture fallback | skipped, with a note | `the_empty_tree_fallback_is_a_picture_and_the_screenshot_capability_holds_it` |
| `screenshot` deny or ask x picture read ahead of the lock (read, plan, action) | not taken, the recogniser never runs | `the_recogniser_never_runs_on_the_read_plan_or_act_path_when_screenshots_are_denied_or_ask` |
| `read` deny x watch: new, or running when a reload denies it | refused, stopped (`watch.revoked`) | `read_deny_refuses_a_watch_through_the_shared_path_and_a_reload_stops_one_already_running` (crates/rpc/tests/lock_split.rs) |
| `read` deny x plan | refused, nothing read | `a_plan_is_refused_when_read_is_denied_and_reads_nothing_first` (same file) |
| broken policy x every capability | deny | `a_capability_ask_counts_as_an_ask_and_a_broken_policy_denies_every_capability` |
| every action kind of `ask.actions` | has a capability | `every_action_and_every_request_needs_the_capabilities_the_table_says` |

## Hot reload

While `mcp` or `daemon` runs, the policy file is read again and swapped in whole when its **content** changes:

- **The daemon** looks every 500 ms (`DESKHAND_POLICY_POLL_MS`, 50 ms to 60 s; `--no-policy-reload` turns watching off). **An in-process `deskhand mcp`** reads it
  before every request, so a change is in force for the very next call; with `--elicit-approvals` too, where it reads it before
  each request the client sends, never for the client's answer to an elicitation and never while a call waits for that
  answer (the change counts from the next request). A client of a daemon (`deskhand mcp --daemon`) has no
  file of its own: the daemon's is the one that counts.
- **A change is a different SHA-256** of the bytes, not a new modification time. Saving the same bytes again is no change. A
  change of who can write the file is one too: a `chmod` that lets other users change it blocks everything at the next poll,
  and one that closes it again applies the same bytes.
- **One swap.** The new file is merged with the command-line flags exactly as at startup (allow-lists intersect, deny and ask
  lists add up, `ask.risky` raises `--risky allow` to ask, the stricter foreground rule wins, the matrix comes from the file)
  and replaces the whole policy, the risky mode and the foreground rule in one step under the engine's lock. No call sees half
  of each. A call that was already past the policy check when the swap happened finishes under the old rules.
- **An edit that is not valid blocks everything** (every app, every capability: `policy_blocked`) until a valid file is saved,
  and so does a file that disappears or cannot be read. **The previous good policy is deliberately not kept.** Whoever edited
  the file meant to change the rules; silently going on under the old ones would hide that their change did not take, and the
  old rules may be exactly what they were tightening. Failing closed costs a blocked agent until the file is fixed; failing
  open could cost what the edit was meant to stop. A broken policy can never widen access.
- **Save atomically** (write a new file and rename it over the old one, which most editors do). An editor that truncates and
  rewrites in place can be caught half-written: that is an invalid file for one poll (everything blocked, written down), then
  the complete file applies. It fails closed either way.
- **Every reload is written down.** The daemon's audit log gets one `policy.reload` line per change, in the hash chain, under
  session `policy`: `file=<file name> old=sha256:<64 hex> new=sha256:<64 hex> applied (version N; capabilities: ...)` with result `ok`,
  or `... invalid, everything is blocked until it is fixed: <why>` with result `policy_blocked`. A missing file is
  `new=missing`. The content itself is never logged, nor the folder the file is in (the hash says which file
  was in force). An in-process `mcp` has no audit log: it writes the same line to stderr.
  `deskhand doctor` (through the daemon or in-process) shows a `policy` check with the current hash, version, capabilities and
  whether the last reload was valid; it fails while the policy is broken.
- **Requests waiting on `ask` are judged again.** Each request still waiting for a person, and each approval granted but not yet
  used, is checked against the daemon's new policy: one whose app it now refuses, or one of whose capabilities it now denies,
  or any at all when the new file is invalid, is **withdrawn**: denied, with `decided_by` `policy reload: <why>`, written to the
  audit log as `approval.withdrawn` under the session that asked. A reload never approves anything: a request the new policy no
  longer asks about stays with the person (and the agent's retry, which no rule now holds, runs without it). The agent's next
  call is refused by the new policy before it reaches the approval anyway.
- **What a reload does not change:** the command-line flags (they are merged with every version of the file, and to change one
  you restart), `--clipboard`, `--upload-dirs`, budgets, the approver mode, `--policy-file` itself, and the browser bridge's site
  policy (`--allow-sites` and friends, which are flags).

### Who can change the rules

Hot reload means **whoever can write the policy file can change the rules of a running daemon, widening them included**.
Before this change a write took effect at the next restart; now it takes effect within half a second. What is built against
the agent rewriting its own rules:

- **The file must be the user's own and writable by its owner only** (Unix): a file that belongs to another account, is group-
  or world-writable, or sits in a folder that is another account's or that others can write (unless the folder is sticky, as
  `/tmp` is) does not load at startup and blocks everything if it becomes so while running. The path may be a link: the folder
  of every link on the way to the file is held to the same rule (whoever can write a link's folder can point it elsewhere), and
  each link, a folder's included, must be the user's or root's.
  What is judged is the file that was opened and read, not a second look at the path, and anything that cannot be checked
  counts as open to others. The folders above those are not checked (that would refuse most home folders on shared machines).
  Access lists are not read: POSIX and macOS ACLs on the file or its folders are not checked (only the owner and the mode
  bits are), and neither are Windows access lists.
- **The agent cannot open it through deskhand**: `open_resource` of the policy file, `file_picker_choose` of it and
  `browser_upload_file` of it are refused (`policy_blocked`), by any spelling: it is compared as its real path, and on Unix a
  hard link to it too. A policy file given as a symbolic link is made real again at every check as well as at startup, so a link
  pointed at another file since startup (which is what a reload now reads) protects that file too. Opening the folder it is in is not refused (that would refuse opening the home folder): an agent walking an app to the file by hand is the limit stated below.
  The same check protects deskhand's other own files (see [Protected files](#protected-files)).

### Protected files

Some of deskhand's own files would hand the agent what it must not have if it could open them in an app (and read them back
with `read_tree`) or give them to a page. `open_resource`, `file_picker_choose` and `browser_upload_file` refuse each of them
(`policy_blocked`; the detail says which kind of file it is, for example "that is deskhand's secrets file", and never its path):

| File | Given by | What is protected |
|---|---|---|
| The policy file | `--policy-file` | the file |
| The secrets file | `--secrets-file` | the file (JSON of the secret values `type_secret` types) |
| The audit log | `--audit`, else the default place | the log, `<log>.<n>` (rotated files, and the names a rotation will use) and `.<log>.lock`, in the log's folder; a hard link to any of them that exists |
| The recording folder | `--record` | the folder and everything under it, by path, and a hard link made outside the folder to a file in it (see below) |

A protected path is refused before the platform looks at it (`file_picker_choose` asks the platform whether the file is usable only
after), so a protected file that does not exist yet (a rotation or a recording to come) gets the same answer as one that does: the
refusal says nothing about which of them exist. Each path is compared by its real place (links and `..` followed; a file that does not exist yet, by its folder's real place)
and by the file's identity (Unix: device and inode; Windows: the volume serial number and the 128-bit file id that NTFS and ReFS
give every name of one file, the 64-bit index where a volume has no 128-bit id), so another spelling, a symbolic link or a hard link
reaches the same refusal on every platform. Each protected path is made real again at every check, so a link retargeted since
startup is followed where it points now.

**Hard links into the recording folder.** A file outside the folder that has more than one name, on the folder's volume, is looked
for inside the folder (every file at any depth, symbolic links not followed); if one of its names is there it is refused as a
recording. An ordinary file (one name) costs one look at itself and is never searched for. The search reads at most 10,000 entries
of the folder; past that it stops and **refuses** the file (failing closed: a file with several names on that volume is refused
rather than let through unchecked), so keep `--record` folders pruned. Still not caught, on any platform: a **copy** of a recording
(a new file, nothing ties it to the folder), and a hard link whose recording has since been deleted from the folder (the file's
other name is no longer a recording). Windows: a volume that keeps no file ids (FAT32, exFAT) has no hard links either.
`deskhand audit export --out/--proof` files are not on the list: they are written by a separate `deskhand audit export` run,
after the daemon started, so the daemon does not know them (`audit export` itself refuses to write over the log). A copy of a
protected file made by other means (an agent with a shell) is an ordinary file; the limits below apply.
- **Every change is in the audit log**, in the hash chain, with both hashes; `doctor` shows the hash in force.
- **`--no-policy-reload`** reads the file once at startup, as before, for a deployment that wants changes only on restart.

What is **not** built: a reload that widens access is not held for a person's confirmation, and deskhand cannot stop an agent
that drives a text editor's own Open dialog by hand, or one with a shell on the same account, from editing the file (an agent
with a shell could already restart the daemon with other flags). Keep the policy file where the agent cannot write it (another
account's folder it can only read, or a root-owned file), and give an untrusted agent no shell, if the rules are to hold
against it.

## `deskhand policy explain` and `deskhand policy check`

```sh
deskhand policy explain Mail input --policy-file ~/.config/deskhand/policy.json
deskhand policy explain Mail all --policy-file p.json --json
deskhand policy explain - clipboard --clipboard both --policy-file p.json   # `-`: no app (the clipboard)
deskhand policy check --policy-file p.json                                  # loads it (or fails like a start would) and prints the rules
```

`explain` takes the same `--policy-file`, `--allow`, `--deny`, `--ask*`, `--risky`, `--foreground` and `--clipboard` as `mcp`
and `daemon`, builds the policy they would run under, and prints every step for that app and capability: the app rules, the
capability rule that applied (`capabilities.apps[Mail].input = deny (a per-app entry replaces the global value)`), the `ask`
rules that name the app or an action of that capability, the engine's gate where one applies (`--clipboard`, `--foreground`,
`--risky`) and the result. The decision is the engine's own: `explain` builds the engine `mcp` would run and asks it, through
the same functions every call is judged with (a test compares the two over a grid of policies). Offline it looks at no app, so it
cannot resolve an app's other names: on the desktop a deny or ask entry also matches every other name the app goes by, and an
allow-list or per-app `allow` entry also matches the app's own name, so a running daemon can answer differently in either
direction, and the output says so. Every refusal the engine gives names the rule too (`the policy denies the input capability for Mail: the policy: capabilities.apps[Mail].input = deny`).

## Migration from version 1

Nothing to do: a file without `version`, or with `"version": 1`, means exactly what it meant before, and every capability is
`allow` for it. To use capabilities, add `"version": 2` and a `capabilities` object. A version 2 file is refused by a build
from before this change (it does not know the `capabilities` key, and refuses unknown keys), so rolling back the binary while
keeping a v2 file stops the daemon rather than dropping the rules silently; keep a v1 copy if you may roll back. Hot reload
needs no change to the file: it applies to version 1 files too.

**A version 1 file that loaded before can now be refused at startup**, because a watched file is held to more than before (hot
reload makes a write take effect at once):

- the file belongs to another user (not root), or is group- or world-writable (mode `0664` or `0666`, say): `chmod go-w` it;
- the folder it is in (or the folder of a link to it) is another user's, or group- or world-writable and not sticky: move it
  to a folder only you can write; a link on the way to it is another user's.

(A file over 256 KiB or not UTF-8 text is refused with or without watching, by the parser bounds that came before this
change.)

Each stops `mcp` or `daemon` with one line (`error: the policy file cannot be used: ...`, exit 2). `--no-policy-reload` reads the
file exactly as before (none of these checks) and never again.
