# Hearth

Voice and text chat for you and your friends. Make a space, share its invite code,
talk. Rooms to write in, voice rooms and direct messages, without feeds, ads or
telemetry. Written in Rust.

- **Light:** the desktop app is one process. About 57 MB of memory during a voice
  call (Task Manager, Windows 11). The server uses a few megabytes.
- **Spaces:** anyone can create a space with its own rooms and invite people with
  an 8-character code. People only see the spaces they belong to; private messages
  work between people who share a space.
- **Private:** TLS for everything on TCP; every voice packet is sealed with
  ChaCha20-Poly1305 using a per-connection key. Clients pin the server's certificate
  on first connect (trust on first use, like SSH).
- **Yours:** one server binary and one SQLite file on any small VPS. The app asks for
  a server address and remembers it, so every group runs its own server.

## Use the app

Extract the zip to a folder and start `hearth.exe`; the first start puts a Hearth
shortcut on the desktop (Settings > Desktop makes it again). Create an account, then
click **+** next to the tabs at the top to create a space or join one with a code.
Each space is a tab. The owner finds its invite code in the space menu (click the
space name, or right-click its tab), creates and deletes rooms (the `+` next to a
section, or right-click a room) and can remove people. Click a voice room to join;
the room you are in shows at the foot of the left pane with its hang-up button, and
mute, deafen and settings sit in the top-right corner.

**People** on the right lists everyone in the space. In your voice room each person
has a volume slider (0–200 %) and a mute button; click anyone else in the list for
the same controls and to message them privately. Both only change what you hear,
and Hearth remembers them per person.

Keybinds work in every app, also while a game has the focus: **Ctrl + Shift + M**
mutes the microphone and **Ctrl + Shift + D** deafens. Change or clear them in
Settings > Keybinds (click the combination, then press the new keys). A bind never
takes the key away: on Windows a bind on a plain letter (say K) still types that
letter everywhere, and while you type in Hearth itself the binds rest. Pick a
combination or an F key if you do not want typing that letter elsewhere to mute you.

Settings live in `%APPDATA%\Hearth\config\config.json`. To run a second account on the
same computer, set `HEARTH_PROFILE=name` before starting the app.

## Run a server on a VPS

Any small Linux VPS works (x64 or ARM). Download `hearth-server-linux-x64.tar.gz`
(or `-arm64`) from the releases, copy it to the server and run:

```
tar xzf hearth-server-linux-x64.tar.gz
cd hearth-server-linux-x64
sudo sh install-server.sh --name "Hearth" --signup-code "pick-a-secret"
```

The script installs `/usr/local/bin/hearth-server`, creates a `hearth` system user,
keeps data in `/var/lib/hearth` and sets up a hardened systemd service that starts on
boot. It opens the port in `ufw` or `firewalld` when one is active. Also allow
**TCP and UDP 7310** in your provider's firewall (in its web console). Running the
script again with a newer binary upgrades the server and keeps the data.

With `--signup-code` only people you give the code to can make an account; they type
it under **Sign-up code** when they create one. Without a code, anyone who knows your
server's address can sign up. The code lives in `/var/lib/hearth/signup-code`: edit the
file to change it (no restart needed). Accounts that exist keep working.

Someone forgot their password? On the server run
`sudo -u hearth hearth-server reset-password NAME --data /var/lib/hearth` and type a
new one (it isn't shown). That account is signed out everywhere and signs in with it.

The server limits abuse on its own: 10 wrong passwords in 15 minutes from one address,
5 sign-ups an hour, 30 open connections per address. A sign-in unused for 30 days ends.

Logs: `journalctl -u hearth -f`. The server copies its database to
`/var/lib/hearth/backups` every day and keeps 14 days. To restore one, stop the
service, put the copy in place of `hearth.db`, delete `hearth.db-wal` and
`hearth.db-shm`, and start it again. Keep a copy of `/var/lib/hearth` on another
machine too: it also holds the TLS identity, and losing that makes every app warn that
the server's identity changed.

For a home PC or quick test, run the binary directly:

```
hearth-server --name "Friends"
```

Options: `--port` (default 7310), `--bind` (default 0.0.0.0), `--data` (default
`./hearth-data`), `--signup-code` (new accounts must give it), `--closed` (only the
first account can sign up). Sign-ups, including tries with a wrong code, are limited to
5 an hour per IP address.

## Publish builds that use your server

The app connects to the address baked in when it is built:

```
$env:HEARTH_DEFAULT_SERVER = "chat.example.com"
powershell -ExecutionPolicy Bypass -File scripts\package.ps1
```

Without it the sign-in screen asks for an address. On GitHub, set the repository
variable `HEARTH_DEFAULT_SERVER` (Settings, Secrets and variables, Actions,
Variables) and push a tag such as `v0.2.0`: the release workflow builds the Windows
app and server and the Linux servers, and attaches them to a GitHub release.

## Build

Requires Rust 1.85+ and, on Windows, the Visual Studio C++ build tools with CMake
(used to compile Opus). On Linux the app also needs `libasound2-dev`.

```
cargo build --release
cargo test --workspace
```

Binaries land in `target/release/`: `hearth` (app) and `hearth-server`.

## Layout

| Path | What |
|---|---|
| `crates/proto` | Wire protocol: JSON messages over TLS, sealed voice packets over UDP |
| `crates/server` | Accounts (Argon2), spaces and invites, channels, history, DMs, voice relay, SQLite |
| `crates/client` | egui desktop app: networking, voice engine (cpal + Opus), UI |
| `scripts` | Windows packaging and the Linux server installer |
| `website` | Static landing page with downloads |

## How voice works

The microphone is resampled to 48 kHz mono, gated by a voice activity detector,
encoded with Opus (32 kbps, 20 ms frames) and sent over UDP. The server decrypts
each frame, and forwards it to everyone else in the same voice channel who isn't
deafened, re-sealed with their key. Each client keeps a small jitter buffer per
speaker (60–300 ms) and mixes them for playback.

## Upgrading from a single-community server

A database from the first version, where everyone shared one set of channels, is
converted on start: its channels become one space named after `--name`, owned by
the first account, and every existing account becomes a member.

## License

MIT. See [LICENSE](LICENSE).
