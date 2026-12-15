#!/bin/sh
# Installs the Hearth server on a Linux VPS (Debian, Ubuntu, Fedora, ...) as a
# systemd service that starts on boot and restarts if it stops.
#
#   sudo sh install-server.sh --name "Hearth"
#
# Run it from the folder of the release archive (it uses ./hearth-server next to it),
# or pass --binary /path/to/hearth-server. Running it again upgrades the binary and
# keeps the data. Options:
#   --name NAME     Server name shown in the app (default "Hearth")
#   --port PORT     TCP and UDP port (default 7310)
#   --binary PATH   The hearth-server binary to install
#   --closed        Only the first account may register
#   --signup-code CODE
#                   New accounts must give this code. Kept in /var/lib/hearth/signup-code;
#                   edit that file to change it (no restart needed), delete it to drop it.
set -eu

NAME="Hearth"
PORT=7310
BINARY=""
CLOSED=""
SIGNUP_CODE=""

while [ $# -gt 0 ]; do
    case "$1" in
        --name) NAME="$2"; shift 2 ;;
        --port) PORT="$2"; shift 2 ;;
        --binary) BINARY="$2"; shift 2 ;;
        --closed) CLOSED=" --closed"; shift ;;
        --signup-code) SIGNUP_CODE="$2"; shift 2 ;;
        -h|--help) sed -n '2,18p' "$0"; exit 0 ;;
        *) echo "Unknown option: $1" >&2; exit 2 ;;
    esac
done

if [ "$(id -u)" -ne 0 ]; then
    echo "Run this as root: sudo sh $0 $*" >&2
    exit 1
fi
if ! command -v systemctl >/dev/null 2>&1; then
    echo "This script needs systemd." >&2
    exit 1
fi
case "$PORT" in
    ''|*[!0-9]*) echo "--port must be a number" >&2; exit 2 ;;
esac
case "$NAME" in
    *\"*|*\\*) echo "--name can't contain quotes or backslashes" >&2; exit 2 ;;
esac

if [ -z "$BINARY" ]; then
    BINARY="$(dirname "$0")/hearth-server"
fi
if [ ! -f "$BINARY" ]; then
    echo "Can't find the server binary at $BINARY. Pass --binary PATH." >&2
    exit 1
fi

echo "Installing $BINARY to /usr/local/bin/hearth-server"
install -m 0755 "$BINARY" /usr/local/bin/hearth-server.new
mv -f /usr/local/bin/hearth-server.new /usr/local/bin/hearth-server

if ! id hearth >/dev/null 2>&1; then
    useradd --system --home-dir /var/lib/hearth --shell /usr/sbin/nologin hearth 2>/dev/null \
        || useradd --system --home-dir /var/lib/hearth --shell /sbin/nologin hearth
fi
install -d -m 0750 -o hearth -g hearth /var/lib/hearth
if [ -f /var/lib/hearth/key.der ]; then
    chmod 600 /var/lib/hearth/key.der
fi
if [ -n "$SIGNUP_CODE" ]; then
    # Written through umask so the code is never readable by other users, even briefly.
    (umask 077; printf '%s\n' "$SIGNUP_CODE" > /var/lib/hearth/signup-code)
    chown hearth:hearth /var/lib/hearth/signup-code
    echo "Sign-ups now need the code you gave."
fi

cat > /etc/systemd/system/hearth.service <<EOF
[Unit]
Description=Hearth chat server
After=network-online.target
Wants=network-online.target

[Service]
User=hearth
Group=hearth
ExecStart=/usr/local/bin/hearth-server --name "$NAME" --port $PORT --data /var/lib/hearth$CLOSED
Restart=on-failure
RestartSec=3
# Hardening: the server only needs its data folder and the network.
UMask=0077
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
PrivateDevices=true
ReadWritePaths=/var/lib/hearth
CapabilityBoundingSet=
RestrictAddressFamilies=AF_INET AF_INET6
LimitNOFILE=65536

[Install]
WantedBy=multi-user.target
EOF

# Open the port if a firewall tool is active. Cloud providers often have their own
# firewall in the web console too: open TCP and UDP $PORT there as well.
if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "Status: active"; then
    ufw allow "$PORT/tcp" >/dev/null
    ufw allow "$PORT/udp" >/dev/null
    echo "Opened $PORT/tcp and $PORT/udp in ufw"
elif command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
    firewall-cmd --permanent --add-port="$PORT/tcp" --add-port="$PORT/udp" >/dev/null
    firewall-cmd --reload >/dev/null
    echo "Opened $PORT/tcp and $PORT/udp in firewalld"
elif command -v iptables >/dev/null 2>&1 && iptables -S INPUT 2>/dev/null | grep -q -- "-j REJECT"; then
    # Oracle Cloud's Ubuntu images end the INPUT chain with a REJECT rule (no ufw).
    for proto in tcp udp; do
        iptables -C INPUT -p "$proto" --dport "$PORT" -j ACCEPT 2>/dev/null \
            || iptables -I INPUT 1 -p "$proto" --dport "$PORT" -j ACCEPT
    done
    if command -v netfilter-persistent >/dev/null 2>&1; then
        netfilter-persistent save >/dev/null 2>&1 || true
    fi
    echo "Opened $PORT/tcp and $PORT/udp in iptables"
fi

systemctl daemon-reload
systemctl enable hearth.service >/dev/null 2>&1
systemctl restart hearth.service
sleep 2

if systemctl is-active --quiet hearth.service; then
    echo
    echo "Hearth is running on port $PORT."
    journalctl -u hearth.service -n 20 --no-pager | grep "SHA-256" | tail -n 1 | sed "s/^.*: /Certificate fingerprint: /" || true
    echo
    echo "Logs:     journalctl -u hearth -f"
    echo "Data:     /var/lib/hearth (daily copies in backups/; keep one elsewhere too)"
    echo "Stop:     systemctl stop hearth"
else
    echo "The service didn't start. See: journalctl -u hearth -n 50" >&2
    exit 1
fi
