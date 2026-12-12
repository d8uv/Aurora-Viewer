# aurora-tui

A keyboard-first terminal viewer for Second Life (Agni), built for roleplay
and for running many avatars side by side in Zellij. It reuses Aurora Viewer's
protocol crates (`aurora-net`, `aurora-msg`, `aurora-llsd`) and follows the
same Firestorm behaviour for outfits, the AO and RLVa, without any graphics,
texture, mesh or audio code.

> **Status: alpha.** Login, outfit restore, chat, IMs, groups, the AO (stand
> cycling included), furniture sits, RLVa, script dialogs and L$ payments have
> been tested by hand on Agni. Expect rough edges; report what you find.

## Running

```sh
cargo run -p aurora-tui -- --help
cargo run -p aurora-tui -- --offline                 # interface preview, no network
cargo run -p aurora-tui -- jane --location home
cargo run -p aurora-tui -- "Jane Doe"                # same account/profile as jane.doe
cargo run -p aurora-tui -- --login Jane Doe --url secondlife://Ahern/128/128/30
```

| Option | Meaning |
|---|---|
| `USERNAME` or `"First Last"` | account; legacy names are normalized to usernames |
| `--login FIRST LAST` | specify a legacy name as two arguments; password and MFA are prompted, never passed on the command line |
| `-a, --account NAME` | optional explicit form of the same account argument |
| `-p, --profile NAME\|DIR` | profile name, or a folder for its own data, cache and log |
| `-l, --location WHERE` | `last`, `home` or a `secondlife://` SLurl (default `last`) |
| `--url SLURL` | start at a location; also accepts `-url` and `--slurl` |
| `--grid GRID\|URI` | select Agni, Aditi or a login URI (default Agni) |
| `--loginuri URI` | specify a login URI directly |
| `--language CODE` | select the interface language (`en`, `fr` or `ja`), including for `--help` |
| `--drawdistance DISTANCE` | draw distance, 32 to 1024 m (default 64) |
| `--bandwidth KBPS` | maximum bandwidth (default 500) |
| `--rlva` | turn RLVa on for this session |
| `--offline` | preview the interface without connecting |
| `--notices` | print the copyright and dependency notices |
| `-V, --version` | print the version; `-h, --help` prints usage |

Without an account argument or configured account, the username is asked
for **before** any profile is locked. `Jane Doe` and `jane.doe` both use the
`jane.doe` profile; `Jane Resident`, `jane.resident` and `jane` use `jane`.
Use the account's legacy name, not its changeable display name.

The password and MFA code are asked for in the terminal, before the
full-screen interface starts. The login channel is `Aurora Viewer (TUI)`,
so these sessions are told apart from the desktop viewer's.

## Keys and commands

There are no modes: you are always typing in the composer, and a letter is
text, never a command. Everything else is reachable three ways, and each one
shows you the others:

1. **Type `/`.** A menu lists the commands as you type: `Tab` or `Enter`
   completes the highlighted one, `Up`/`Down` choose, `Esc` hides it. A word
   that is not a command is refused with a suggestion (`/hom` offers `/home`);
   it is never spoken or sent as an IM. `/say /text` sends a line that starts
   with a slash exactly as typed.
2. **The palette** (`F2`, `Ctrl+Space` or `/palette`): type to find a command,
   a person, an outfit, a landmark, a notecard, an AO set or a chat, then
   `Enter`.
3. **The mouse and the sidebar**: click, or `F3` and the arrow keys. `Enter`
   on a person opens a menu of what you can do to them (a letter or
   `Up`/`Down` + `Enter`); a double-click does the usual action at once.

The bottom bar keeps the main keys visible, including `F5`/`F6` to change
chats when the chat list is hidden in a narrow pane. The sidebar shows its
tab commands and, when focused, how to select a row and open its actions.
Use `F3` again or `Esc` to return to the composer.
Command buttons act on the selected person when clicked; when typed, `/walk`,
`/who`, `/im` and `/pay` take a name. In a person's IM, `/tpoffer [message]`
and `/tprequest [message]` act on that person. Outside an IM, give either
command a nearby person's or friend's name, or a UUID. A UUID may be followed
by a message; otherwise the whole argument is the person's name.

Each chat keeps its own unsent draft, cursor and sent history until it is
closed. The composer grows as you type (up to eight rows, depending on pane
height), wraps at word boundaries and scrolls to the cursor. `Shift+Up` and
`Shift+Down` move through wrapped lines, as in WeeChat.

Every action is a command with a name, so the three ways cannot drift apart:
`/help` lists them (`F1`), `/help pay` describes one, and the palette shows
each command's typed form beside its description.

| Key | Does |
|---|---|
| `Enter` | send (`Alt+Enter` or `Shift+Enter`: new line) |
| `Up`/`Down`, `PageUp`/`PageDown` | sent history, scroll back |
| `Shift+Up`/`Shift+Down` | move between wrapped input lines |
| `Tab` | complete a command or a nearby name |
| `Esc` | back out: hide a menu, close a window, stop walking, clear a search, leave the sidebar |
| `F1` / `F2` / `F3` / `F4` | help / palette / sidebar focus / pending dialogs |
| `Alt+1`–`Alt+9`, `Alt+a`, `F5`/`F6` | chat number, next unread chat, previous/next chat |
| `Ctrl+C` twice | log out and quit |

Chat syntax is the viewers' own and is not a command: `/w text` whisper
(10 m), `/s text` shout (100 m), `/me text` or a leading `:` emote,
`/3 text` and `/-999 text` script channels, `// text` the last channel used.

| Command | What it does |
|---|---|
| `/help [command]` | the keys and commands, or one command |
| `/im name`, `/group name` | open an IM or a group chat |
| `/pay [name] [amount]` · `/balance` | pay L$ (in an IM, the other person) · show your balance |
| `/tp SLurl` (`/teleport`) · `/home` (`/tph`) | teleport to a place · home |
| `/walk name` · `/stop` | walk to someone nearby (`Esc` also cancels) · stop |
| `/sit [seat]` · `/stand` · `/groundsit` | sit on a seat, stand, sit on the ground |
| `/tpoffer` · `/tprequest` | offer or request a teleport: `[message]` in their IM, otherwise `name` or `uuid [message]` |
| `/who [name]` (`/inspect`) | the Inspect window |
| `/outfit [name]` · `/ao [on\|off\|sits\|cycle\|next\|prev\|set name]` | wear an outfit (no name opens the picker) · the animation overrider |
| `/afk` · `/dialogs` · `/close` · `/quit` (`/logout`) | away · open the oldest waiting dialog · close this chat · log out |
| `/radar` · `/friends` · `/go` · `/sidebar [on\|off]` | show a sidebar tab, show or hide the sidebar |
| `/find [text]` · `/palette [text]` · `/say text` | filter the chat · the palette · send exactly as typed |
| `/paths` | show the actual configuration, data, cache, diagnostic-log and chat-log locations |

A macro (`macros.toml`, below) shows in the `/` menu with its expansion. A
macro with the name of a built-in command replaces it.

Only `/tph` is taken from Firestorm's chat-bar names so far (and `/tpoffer`
accepts the UUID first, as Firestorm's `/offertp` does). Not ported yet:
`/gtp`, `/cao`, `/calc`, `/rolld`, `/key2name`, `/mapto` and an `/offertp`
alias.

The old vim-style keys are still there for those who want them: set
`navigation_mode = "vim"` in `config.toml` (see Configuration). Esc then leaves typing
for NORMAL, where single letters run commands as before (`i` or `Enter`
types again, `?` lists the keys), and the mode shows beside the composer.
The chords above work in both keymaps. The default keymap binds nothing that
Zellij's default configuration uses (`Ctrl+g/q/p/n/s/o/t/h/b`,
`Alt+f/n/i/o/h/j/k/l` and `Alt+[ ] = - + p`, the arrow chords). On macOS,
`Alt` chords need the terminal's "Option as Meta" setting; if an input
method takes `Ctrl+Space`, use `F2`.

There is no walking with the arrow keys: the sidebar lists places instead,
each one read as a single line of plain text, and the terminal cursor sits
on the selected line for screen readers.

- **Radar**: nearby avatars by range, using their account's legacy name by
  default ("Fae Charm, 12 m north-east, 3 m up, sitting, typing") so lists stay
  compact, uniform and readable. `Enter` opens the person's menu.
- **Inspect popup** (`/who name`, or Inspect in the menu): all three levels of Second Life identity — display name,
  legacy name + username, and avatar UUID — plus place, friend state and the
  hover text of their attachments (titlers). Scroll with `Up`/`Down`,
  `PageUp`/`PageDown` or the mouse wheel; `Esc` returns to the same sidebar tab
  and selection. IM, pay and teleport actions stay available in the popup.
- **Friends**: online first, then alphabetically by account name. `Enter` opens
  the person's menu (IM first; Request TP opens an IM ready to send
  `/tprequest`, Offer TP offers a teleport). Chat transcripts, IM headers and the status bar show the
  complete Firestorm-style name (`Display Name (username)`, omitting a
  redundant `(username)` when both match, such as `Kit Ristow`).
- **Go**: things to sit on, named after their object ("Bar stool: Left seat,
  sit: Relax, text: …") with where they are; until the simulator sends the
  object's name the line says so. Then people within 100 m: their menu
  starts with a teleport 1.5 m in front of them, facing them (a parcel
  landing point can still move you); `Enter` on a seat sits. Then the AO sets, the confirmed playing animation and
  cycle mode. The header shows only **AO: On** or **AO: Off**.
  Go's clickable controls are commands too: `/ao` toggles the AO, `/ao sits`
  the sit overrides, `/ao prev` and `/ao next` select the previous/next
  animation, `/ao cycle` toggles automatic cycling and `/ao set name` picks
  a set.

**Walk to** (in a person's menu, the **/walk** button, or `/walk name`)
is a separate alternative when teleport routing sends you to a landing zone.
It uses ordinary simulator movement, never overrides parcel access or routing.
The person must have a precise object-update position within **100 m** (not
just a coarse radar position), and you must be standing on the same floor
(at most 2 m height difference), not sitting, flying or AFK. It walks to a
fixed spot 1.5 m in front of them and stops within 0.8 m, facing them.
**Esc** or `/stop` cancels; sitting, AFK, a teleport or a region change also
cancels. No progress for 3 seconds, a different floor, or 120 seconds total
stops the attempt with a message. There is no obstacle pathfinding: walls
may block it. Requesting a teleport from someone in the scene remains the
simplest workaround. Walk to still needs human grid testing.

Mouse support is enabled automatically:

- Click a chat in the left rail or a sidebar tab to switch to it.
  In a narrow pane, click the chat name above the composer to open a chat
  picker instead.
- Click a sidebar row to select it; double-click to perform its usual action.
  In Go, **Open** does the same. Selecting a seat or a person once never sits
  or teleports you.
- The sidebar's **/im**, **/pay**, **/tpoffer** and **/tprequest** buttons act
  on the selected person. Click the **L$** balance in the header to refresh it.
- Scroll over chat to read earlier messages, or over the sidebar to select
  its rows. Scroll over the left rail to switch chats.
- Click in the composer to position the cursor, and **Send** to send.
- Dialog buttons and palette results are clickable; **[x]** closes an overlay.
  Hold Shift for your terminal's native text selection/copy (depending on
  the terminal and Zellij mouse settings).

Nearby and group posts longer than 1023 UTF-8 bytes are split on sentence or
word boundaries (never inside a character), with `...` continuation markers
and a 375 ms pause between parts. An emote keeps its `/me` on every part.
Direct IMs use Aurora Viewer's transport splitter without added markers, so
its Chat Service history can reconcile the packets with a single logged post.
There is no byte or split counter in the composer.
Chat and system-message timestamps use SLT (`America/Los_Angeles`), including
Pacific daylight-saving transitions, regardless of the host's time zone.

Script dialogs, text boxes, link requests, permission requests, inventory offers and
teleport lures are queued. They never take the keyboard while the composer
holds text: the status bar shows how many are waiting; click it, press `F4` or type `/dialogs` to open the oldest. In a
dialog, `1`–`9`, `0`, `a`, `b` pick buttons laid out as Second Life does
(three columns, bottom to top); `Enter` chooses the highlighted default.
For explicit Yes/No menus and confirmation prompts, `Enter` means yes and `Esc`
means no. For other script menus and text boxes, `Esc` keeps the prompt for later.
Link requests show the message and URL; `y` or **Open link** opens an
HTTP(S) URL on the machine running the viewer (`Enter` also opens), and `n` or
`Esc` declines. `c` or
**Copy link** sends the URL to the terminal clipboard using OSC 52 without
closing the request. This works over SSH when Zellij and the local terminal
allow clipboard writes; some terminals disable or ask permission for them.
Opening never happens without your confirmation.

## Configuration

`~/.config/aurora-tui/config.toml` (flat `key = value`):

```toml
account = "jane.resident"
grid = "agni"                # "aditi" or a custom login URL also work
draw_distance = 64          # metres
bandwidth_kbps = 500
enable_rlva = false
message_split_delay_ms = 375
show_sidebar = true
navigation_mode = "chat"    # "chat" (no modes) or "vim" (INSERT/NORMAL modes)
list_name_format = "legacy" # "legacy", "username", "display" or "complete"
keyword_alerts = "auto"     # "off", or e.g. "dragon, roleplay"
save_chat_logs = false      # local chat, IMs and groups
# chat_log_location = "/path/to/accounts"

[away]
idle_minutes = 15           # automatic away status (0: never)
auto_reply = "Away from keyboard, back soon."

# Terminal bell (\x07): Zellij marks the tab.
[bell]
enabled = true
instant_messages = true
dialogs = true
teleport_offers = true
local_chat_while_away = true
keyword_alerts = true
```

Old short names are no longer read; use the names above. Profile settings
override global settings. New profile stubs
list every setting, including `chat_log_location`; existing files are never
rewritten.
Named profiles also create a commented global configuration on first use,
without replacing an existing file. An explicit `--profile DIR` stays
self-contained and does not create a global configuration.
Named profile overrides live in
`~/.config/aurora-tui/profiles/<profile>/{config,macros}.toml`. On first use
of this layout, missing files are copied from the old
`~/.local/share/aurora-tui/<profile>/` directory. Originals are retained,
and an existing destination always wins.

`keyword_alerts = "auto"` alerts on your names as before; `"off"` disables keyword
alerts. A comma-separated list replaces automatic name matching and matches
case-insensitive substrings in nearby and group chat. Direct IM notifications
still follow `bell.instant_messages`. `bell.keyword_alerts` controls the keyword bell.

When `save_chat_logs = true`, Aurora Chat uses Aurora Viewer's default accounts
directory, not the TUI profile: on Linux,
`~/.config/auroraviewer/accounts/<account-id>/chat_logs/<grid>/`.
`chat_log_location` overrides the accounts root, with the same meaning as
Aurora Viewer's transcript-location setting. Use the same value in both
viewers when the desktop viewer uses a custom location. Existing legacy
account folders use upstream's shared-folder placement and naming rules;
their `conversation.log` is left untouched.

Opening an IM automatically restores recent history using Aurora's own
plaintext/Chat Service stitcher. New messages append using its logger and
update the conversation index in Aurora-owned folders. Chat Service archives
remain in Aurora's default per-account settings directory, independently of
the selected transcript location, exactly as on desktop. Switch viewers
after a clean exit so queued writes finish. These files contain private
conversations; protect the folder. Logging remains off by default.
The startup message shows whether logging is enabled and its resolved
directory. `/paths` shows it again, including custom locations; do not look
for conversation transcripts in the diagnostic `logs/` folder.

`~/.config/aurora-tui/macros.toml` maps `/alias` to a line:

```toml
atk = "/3 attack"
heal = "/3 heal"
```

## Many instances on one machine

Like desktop Aurora, paths come from the platform's standard-directory
API. Existing desktop conventions take precedence: diagnostic logs share
its logs directory, and inventory caching reuses its sealed cache store.
New TUI-specific configuration, state and runtime locks follow XDG.
Linux paths respect `XDG_CONFIG_HOME`, `XDG_DATA_HOME`, `XDG_STATE_HOME`,
`XDG_CACHE_HOME` and `XDG_RUNTIME_DIR`; the defaults are:

| Files | Default location |
|---|---|
| Shared configuration and macros | `~/.config/aurora-tui/` |
| Profile configuration and macros | `~/.config/aurora-tui/profiles/<profile>/` |
| Diagnostic log | `~/.local/share/auroraviewer/logs/aurora-tui-<profile>.log` |
| TUI state and SSH runtime fallback | `~/.local/state/aurora-tui/` |
| Instance lock | `$XDG_RUNTIME_DIR/aurora-tui/` when safe and available |
| Inventory metadata cache | `~/.cache/auroraviewer/store/inventory/` |
| Conversation transcripts | `~/.config/auroraviewer/accounts/<account-id>/chat_logs/<grid>/` |

Desktop Aurora's custom cache location is also respected. `/paths` reports
the exact locations, including a runtime fallback when SSH has no usable
`XDG_RUNTIME_DIR`. `~/.local/cache` is not a standard Linux cache location.
Existing local files are not deleted. A second
instance of the same profile is refused. Opt-in conversation transcripts and
Chat Service archives deliberately share desktop Aurora's per-account files;
other profile data stays isolated. The desktop viewer's single-instance D-Bus name and `auroraviewer://`
link handler are never registered, so
twelve clients start independently of each other and of a running desktop
viewer.

The default profile name is the canonical username, not `default`. Start
separate clients as `aurora-tui jane` and `aurora-tui john.doe`, or launch
without arguments and enter each account when prompted. A configured global
`account` remains a default; supply a different account to override it.

On first use, the profile gets a commented **config.toml** with its account
and examples of settings you can override. Existing files are never replaced.
Settings precedence is **CLI > profile config > global config > built-ins**.
Profile `macros.toml`, if present, overrides matching global macros.
`--profile NAME` or `--profile DIR` can reopen a profile using its configured
account without `-a`; named profiles and explicit folders still work.
Earlier alpha folders such as `jane_doe` are not moved or deleted automatically;
use `--profile jane_doe` to select that profile and copy its existing overrides.
An explicit `--profile DIR` remains portable: configuration, logs and its
lock stay in `DIR`, with its cache under `DIR/cache/store/`.

### Inventory cache

Fetched inventory metadata is saved on clean exit and checked against the
next login's authoritative folder skeleton. Matching folders need no fetch;
changed folders and missing/corrupt caches are fetched normally. Reads,
encoding and writes run off the UI thread, and live server replies take
precedence over cached entries. Nothing is fetched just to fill the cache.

The cache uses desktop Aurora's binary LLSD encoder/decoder, sealed-file
implementation, installation key, keyed filenames and atomic writes.
An existing desktop inventory snapshot can seed the TUI. TUI snapshots use
their own `.tui.inv` suffix, isolated by account and grid: its partially
loaded inventory must not overwrite the desktop's more complete snapshot
when both clients run. Deleting the cache is harmless. No textures, meshes,
audio or other asset contents are cached, and offline preview never opens
the cache or the credential store.

[`zellij-layout.kdl`](zellij-layout.kdl) opens one tab per avatar:

```sh
zellij --layout crates/aurora-tui/zellij-layout.kdl
```

### Remembered logins on a headless machine

Logins are remembered in the same Secret Service entries as the desktop
viewer (service `Aurora Viewer`, account `grid|username`; the `$1$` hash,
never the password; MFA authorizations for 30 days). Over SSH, or on a Pi
without a desktop, start an unlocked keyring in the session before the
clients, for example:

```sh
eval "$(dbus-launch --sh-syntax)"
echo -n "$KEYRING_PASSWORD" | gnome-keyring-daemon --unlock --components=secrets
```

Without a Secret Service nothing is stored, and the password is asked for at
each login. There is no plain-text fallback.
Earlier logins remembered under a legacy-name spelling rather than the
canonical username may need to be remembered again once; the old keyring
entries are not deleted or migrated.

## What is sent and what is skipped

- **Appearance:** the Current Outfit Folder is read at login, worn
  attachments are restored as Firestorm does, and server-side baking is
  requested with the COF version, so other residents see the avatar normally.
  Saved outfits built in the desktop viewer can be worn with `o`.
- **No visual assets:** no texture, mesh, material or sound is downloaded or
  decoded. Object updates are kept only for radar, attachments, hover text
  (titlers) and sitting. The names of nearby seats are asked for with
  RequestObjectPropertiesFamily, at most 8 a second, each object once.
- **Interest list:** the camera sits just behind the avatar with `Far` at 64 m
  by default; `--drawdistance 32` keeps busy regions quieter.
- **Agent updates:** sent on any change (movement, rotation, flags) and as a
  1 Hz keep-alive while still, by the shared `aurora-net` session.
- **Redraws:** only on network events, key presses and a 1 Hz status tick.
- **AO:** reads `#AO` folders and ZHAO-II/Firestorm notecards, drives
  stands (with the cycle timer), walks, sits and ground sits by starting and
  stopping animations on the simulator. Stock stands are suppressed while
  overridden and restored when the AO is disabled; stock sit signals remain
  authoritative. The status shows an animation name only after the simulator
  lists it as playing. Unconfirmed starts get at most three retries, two seconds
  apart, with failures logged; a region change starts a fresh reconciliation.
  Inventory reads wait for the region's inventory capabilities, even when login
  already supplied the folder skeleton. Failed folder reads are reported in
  System and retried on the next region's inventory capabilities or a reconnect.
  Folder options and the cycle cursor/timer are shared directly with the
  desktop AO's dependency-free `ao/cycle.rs`: `CY` enables cycling, `CT`
  supplies its interval, and `RN` randomizes selection. A `CY` folder without
  a positive `CT` advances on state entry, not on a made-up timer. Like the
  desktop quick control, enabling cycling without an interval arms 30 seconds.
  Go's cycle changes last for this session and never rewrite inventory.
- **Furniture animations:** standing up or changing seats stops animations
  attributed to the old furniture linkset, including its child prims, without
  stopping the avatar's own AO or worn attachments.
- **L$ balance and payments:** the header shows your L$ balance beside the SLT
  clock as soon as the simulator reports it, briefly flashing `+N` / `-N` when
  it changes. Incoming payments update the balance and are recorded in System
  (and in the payer's IM buffer when open). Press `$` on any Radar, Friends,
  Go person or Inspect screen — or run `/pay` — to open the Pay modal with
  quick-amount chips (`L$ 1`, `L$ 5`, `L$ 10`, `L$ 20`), live post-payment
  balance preview, confirmation before sending, and RLVa `@pay` / `@sendim` /
  `@recvim` enforcement.
- **RLVa** (with `--rlva`): the chat, emote, channel, IM, teleport and sit
  restrictions and the `@sit`, `@unsit`, `@tpto`, `@redirchat` family.
  Restrictions the terminal cannot honour are refused rather than claimed.

## Dependency boundary

```sh
bash crates/aurora-tui/check-dependencies.sh
```

The script asks Cargo for the normal and build dependencies of `aurora-tui`
alone, on every target, and fails on any GPU, windowing, egui, JPEG2000,
geometry, V-HACD, audio, voice or media crate, or on `aurora-assets` with its
`visual` feature. Workspace builds unify features, so run it on the crate
alone. `zbus` appears only through the `keyring` Secret Service backend, as
in the desktop viewer.

The seams in the shared crates are small:

- `aurora-assets`: the decoders and V-HACD moved behind a default `visual`
  feature; the desktop viewer is unchanged.
- `aurora-net`: `login::set_channel` and `login::channel()`, so a client can
  name its own channel; the desktop default stays the same.

`aurora-viewer` is not a Cargo dependency. Its pure AO cycle module is
compiled directly by both front ends, as is its machine identity helper.
The desktop cycle type remains re-exported from the same place; its runtime
and quick controls delegate to the extracted code without changing behavior.
The remaining AO, RLVa and outfit integrations depend on the scene, UI and
full `World`, so the terminal viewer carries compact adapters/ports of the
same Firestorm rules (each file names its sources and their notices).

## Cross-compiling from Linux

[`cross`](https://github.com/cross-rs/cross) is a **developer tool**, not a
viewer dependency. Install it once and run Docker (or a cross-supported Podman
setup), then build only the TUI:

```sh
cargo install cross --locked --version 0.2.5
bash crates/aurora-tui/build-cross.sh all
```

Or build just one target; add `--dev` for a faster development build:

```sh
bash crates/aurora-tui/build-cross.sh x86_64-unknown-linux-gnu
bash crates/aurora-tui/build-cross.sh aarch64-unknown-linux-gnu
bash crates/aurora-tui/build-cross.sh x86_64-pc-windows-gnu
bash crates/aurora-tui/build-cross.sh x86_64-pc-windows-gnu --dev
```

Distribution builds use the release profile. Executables are in
`target/cross/<target>/<target>/release/aurora-tui` (`aurora-tui.exe` for
Windows); `--dev` uses `debug/` instead. Each target has an isolated build cache
inside `target/cross/`: native build scripts compiled against the host's
newer glibc cannot be reused inside older cross containers, and containers
with different host libraries must not reuse each other's build scripts.
These use the pinned workspace Rust toolchain. The wrapper selects the crate-local
[`Cross.toml`](Cross.toml); it does not change desktop build settings.
Windows uses a digest-pinned newer cross image because the stable 0.2.5 image's MinGW
lacks Rust's `synchronization` import library. Git worktrees mount their
shared Git metadata read-only so version provenance survives container builds.
Source archives without Git follow the normal `AURORA_VERSION_TAG` convention.
Compilation and offline checks are not live-grid validation on those systems.

## `archive/tui-chat` post-mortem

The retired branch was read through its last ten commit summaries and diff
statistics only. Nothing was merged, cherry-picked or copied. Its later fixes,
for outfit restoration, animation transitions and precise radar positions,
were used as regression cases to check in this design.

## Tests

```sh
cargo test --workspace -- tui_ ao::tests ui::ao::tests::quick_
cargo clippy -p aurora-tui --all-targets --locked -- -D warnings
```

Never test with automated logins to the grid. Measured on Agni, one client
stays under 200 MB of memory; idle CPU and the twelve-client Pi 5 budget have
not been measured yet.
