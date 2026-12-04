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
cargo run -p aurora-tui -- --account jane.resident --location home
```

| Option | Meaning |
|---|---|
| `-a, --account NAME` | account to log in as (also names the profile) |
| `-p, --profile NAME\|DIR` | profile name, or a folder for its own data, cache and log |
| `-l, --location WHERE` | `last`, `home` or a `secondlife://` SLurl (default `last`) |
| `--grid URI` | login URI (default: the Second Life main grid) |
| `--far DISTANCE` | draw distance, 32 to 1024 m (default 64) |
| `--bandwidth KBPS` | maximum bandwidth (default 500) |
| `--rlva` | turn RLVa on for this session |
| `--offline` | preview the interface without connecting |
| `--notices` | print the copyright and dependency notices |

The password and MFA code are asked for in the terminal, before the
full-screen interface starts. The login channel is `Aurora Viewer (TUI)`,
so these sessions are told apart from the desktop viewer's.

## Keys

Two modes, Helix/Vim style. No key that Zellij uses in its default
configuration is bound (`Ctrl+p/t/n/h/s/o/q/g`, `Alt+h/j/k/l/n/f/i/o`).

**INSERT** (default, typing in the composer)

- `Enter` send · `Esc` NORMAL · `Up`/`Down` sent history · `PageUp`/`PageDown` scroll
- `/w text` whisper (10 m) · `/s text` shout (100 m) · `/me` or a leading `:` emote
- `/3 text`, `/-999 text` script channels · `// text` the last channel used
- `Ctrl+Space` palette: outfits, landmarks, notecards, AO sets, buffers

**NORMAL**

- `i` or `Enter` INSERT · `1`–`9` buffer · `[` `]` previous/next · `Tab` next unread
- `j`/`k`, `g`/`G`, `PageUp`/`PageDown` scroll · `/` search · `c` close buffer
- `r` radar · `p` inspect popup · `f` friends · `a` go · `s` show/hide the sidebar
- In the sidebar: `j`/`k`, `g`/`G` select, `h`/`l` tab, `Enter` acts on the
  row, `p` inspect, `m` IM, `$` pay L$, `t` offer teleport, `T` request a teleport
- `n`/`N` next/previous animation · `A` AO on/off · `S` AO sits on/off
- `C` automatic cycling on/off (mode and controls in Go)
- `o` outfits · `d` dialogs · `x` stand up · `z` AFK · `?` help
- `Ctrl+C` twice: log out and quit

Slash commands: `/tp SLurl`, `/home`, `/sit name`, `/stand`, `/groundsit`,
`/im name`, `/pay [name] [amount]`, `/balance`, `/group name`, `/outfit name`,
`/afk`, `/close`, `/quit`, `/help`.
In an IM, `/tprequest message` asks them to teleport you (they must be
online, as in Firestorm), `/tpoffer message` offers them a teleport, and
`/pay [amount]` opens the payment dialog for that resident.

There is no walking with the arrow keys: the sidebar lists places instead,
each one read as a single line of plain text, and the terminal cursor sits
on the selected line for screen readers.

- **Radar**: nearby avatars by range, using their account's legacy name by
  default ("Fae Charm, 12 m north-east, 3 m up, sitting, typing") so lists stay
  compact, uniform and readable. `Enter` opens Inspect.
- **Inspect popup** (`p`, or `Enter` on a radar row): all three levels of Second Life identity — display name,
  legacy name + username, and avatar UUID — plus place, friend state and the
  hover text of their attachments (titlers). Scroll with `j`/`k` or the mouse
  wheel; `Esc` returns to the same sidebar tab and selection. IM and teleport
  actions remain available in the popup.
- **Friends**: online first, then alphabetically by account name. `Enter` opens
  an IM, `p` inspects, `T` opens an IM ready to send `/tprequest`, `t` offers
  a teleport. Chat transcripts, IM headers and the status bar show the
  complete Firestorm-style name (`Display Name (username)`, omitting a
  redundant `(username)` when both match, such as `Kit Ristow`).
- **Go**: things to sit on, named after their object ("Bar stool: Left seat,
  sit: Relax, text: …") with where they are; until the simulator sends the
  object's name the line says so. Then people within 100 m: `Enter`
  teleports 1.5 m in front of them, facing them (a parcel landing point can
  still move you). Then the AO sets, the confirmed playing animation and
  cycle mode. The header shows only **AO: On** or **AO: Off**.
  Go's clickable controls also work from the keyboard: `A` toggles the AO,
  `S` toggles sit overrides, `N`/`n` select the previous/next animation,
  and `C` toggles automatic cycling.

Mouse support is enabled automatically:

- Click a chat in the left rail or a sidebar tab to switch to it.
  In a narrow pane, click the chat name above the composer to open a chat
  picker instead.
- Click a sidebar row to select it; double-click or press **Open** to act.
  Selecting a seat or a person once never sits or teleports you.
- The sidebar's **IM**, **Pay**, **Offer TP** and **Request TP** buttons act on the
  selected person. Click the **L$** balance in the header to refresh it.
- Scroll over chat to read earlier messages, or over the sidebar to select
  its rows. Scroll over the left rail to switch chats.
- Click in the composer to position the cursor, and **Send** to send.
- Dialog buttons and palette results are clickable; **[x]** closes an overlay.
  Hold Shift for your terminal's native text selection/copy (depending on
  the terminal and Zellij mouse settings).

Posts longer than 1023 UTF-8 bytes are split transparently on sentence or
word boundaries (never inside a character), with `...` continuation markers
and a 375 ms pause between parts. An emote keeps its `/me` on every part.
There is no byte or split counter in the composer.
Chat and system-message timestamps use SLT (`America/Los_Angeles`), including
Pacific daylight-saving transitions, regardless of the host's time zone.

Script dialogs, text boxes, link requests, permission requests, inventory offers and
teleport lures are queued. They never take the keyboard while the composer
holds text: the status bar shows `Dlg: N`, and `d` opens the oldest. In a
dialog, `1`–`9`, `0`, `a`, `b` pick buttons laid out as Second Life does
(three columns, bottom to top); `Esc` puts it back in the queue.
Link requests show the message and URL; `y` or **Open link** opens an
HTTP(S) URL with the local system's `xdg-open` (which requires a configured
browser), and `n` declines. Opening never happens without your confirmation.

## Configuration

`~/.config/aurora-tui/config.toml` (flat `key = value`):

```toml
account = "jane.resident"
far = 48
bandwidth = 300
rlva = false
split_delay_ms = 375
sidebar = true
list_names = "legacy"  # "legacy" (default), "username", "display" or "complete"

[afk]
minutes = 15           # automatic AFK after this idle time (0: never)
reply = "Away from keyboard, back soon."

# Terminal bell (\x07): Zellij marks the tab.
[bell]
enabled = true
im = true
dialog = true
lure = true
local_when_afk = true
mention = true
```

`~/.config/aurora-tui/macros.toml` maps `/alias` to a line:

```toml
atk = "/3 attack"
heal = "/3 heal"
```

## Many instances on one machine

Each profile has its own `~/.local/share/aurora-tui/<profile>/` (inventory
cache, log, `instance.lock`) and `~/.cache/aurora-tui/<profile>/`. A second
instance of the same profile is refused; different profiles never share a
file. The desktop viewer's single-instance D-Bus name, `auroraviewer://`
link handler and `~/.local/share/auroraviewer` folders are never touched, so
twelve clients start independently of each other and of a running desktop
viewer.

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
  by default; `--far 32` keeps busy regions quieter.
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
