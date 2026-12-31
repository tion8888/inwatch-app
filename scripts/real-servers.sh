#!/bin/bash
# Starts real mail and calendar servers on this computer for tests/real_servers.rs. Linux and root only,
# because the servers insist on users of their own. Everything they keep is in a new folder under /tmp,
# and only what this script started there is ever stopped or removed. Best in a container or a machine for nothing else.
#
#   apt-get install dovecot-imapd cyrus-imapd cyrus-caldav sasl2-bin libsasl2-modules-db
#   (The packages for Dovecot and Cyrus exclude each other. Install Cyrus last, then take the files in
#   usr/lib/dovecot from the dovecot-imapd package, with apt-get download and dpkg -x.)
#   python3 -m venv <folder> && <folder>/bin/pip install radicale aiosmtpd
#   scripts/real-servers.sh <folder> start   (prints what to set for the test)
#   scripts/real-servers.sh <folder> stop    (with that still set)
#
# Cyrus is what Fastmail runs. Dovecot is the most common server elsewhere, and Radicale a small one for calendars.
set -eu
[ $# = 2 ] && { [ "$2" = start ] || [ "$2" = stop ]; } || { echo "Usage: $0 <folder> start|stop" >&2; exit 2; }
[ "$(uname)" = Linux ] && [ "$(id -u)" = 0 ] || { echo "This needs Linux and root." >&2; exit 1; }
py=$(realpath "$1"); user=me@example.com; password=app-password
ports="10143 10144 10080 10232 10025"
is_open() { (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null; }
wait_for() { # port, open or closed
    for _ in $(seq 150); do
        if is_open "$1"; then now=open; else now=closed; fi
        [ $now = "$2" ] && return
        sleep 0.2
    done
    echo "Port $1 is not $2 after 30 seconds" >&2; exit 1
}
# When a process began, in ticks since the computer started. Its name can contain spaces, so count from behind it.
began() { sed 's/.*) //' "/proc/$1/stat" 2>/dev/null | cut -d' ' -f20; }
# Keeps which process a server is, and when it began. Its number alone may belong to another program later.
keep() { # name
    for _ in $(seq 50); do [ -s "$here/$1.pid" ] && break; sleep 0.1; done
    pid=$(head -1 "$here/$1.pid" | tr -dc 0-9)
    echo "$pid $(began "$pid")" >> "$here/made-by-real-servers"
}
stop() {
    while read -r pid start; do
        if [ -n "$start" ] && [ "$(began "$pid")" = "$start" ]; then kill "$pid" 2>/dev/null || true; fi
    done < "$here/made-by-real-servers"
    # A server that still holds its port would keep the next one from starting.
    for port in $ports; do wait_for "$port" closed; done
    rm -rf "$here"
}
if [ "$2" = stop ]; then
    here=${INWATCH_REAL_SERVERS:?is not set. Set it to what start printed.}
    # A folder that this script made: its name, not a link, owned by root, and with the mark inside.
    [[ "$here" =~ ^/tmp/inwatch-real\.[A-Za-z0-9]{10}$ ]] && [ ! -L "$here" ] && [ -d "$here" ] && [ "$(stat -c %u "$here")" = 0 ] && [ -f "$here/made-by-real-servers" ] ||
        { echo "$here was not made by this script, so nothing was stopped or removed." >&2; exit 1; }
    stop; exit
fi
for port in $ports; do
    ! is_open "$port" || { echo "Port $port is in use. If these servers are running already, stop them first." >&2; exit 1; }
done
here=$(mktemp -d /tmp/inwatch-real.XXXXXXXXXX); touch "$here/made-by-real-servers"
# Servers that started stay running for a look at their logs, so say how to end them.
trap '[ $? = 0 ] || echo "It did not start. To clean up: INWATCH_REAL_SERVERS=$here $0 $py stop" >&2' EXIT
mkdir -p "$here"/{dovecot,mail,cyrus,radicale,sink}; chmod 755 "$here"

# Dovecot
chown nobody "$here/mail"
cat > "$here/dovecot.conf" <<E
base_dir = $here/dovecot
protocols = imap
listen = 127.0.0.1
ssl = no
disable_plaintext_auth = no
log_path = $here/dovecot.log
mail_location = maildir:$here/mail/%u
first_valid_uid = 1
service imap-login {
  inet_listener imap {
    port = 10143
  }
  inet_listener imaps {
    port = 0
  }
}
passdb {
  driver = static
  args = password=$password
}
userdb {
  driver = static
  args = uid=$(id -u nobody) gid=$(id -g nobody) home=$here/mail/%u
}
namespace inbox {
  inbox = yes
  mailbox Drafts {
    special_use = \\Drafts
    auto = create
  }
  mailbox Sent {
    special_use = \\Sent
    auto = create
  }
  mailbox Trash {
    special_use = \\Trash
    auto = create
  }
  mailbox Junk {
    special_use = \\Junk
    auto = create
  }
  mailbox Archive {
    special_use = \\Archive
    auto = create
  }
}
E
dovecot -c "$here/dovecot.conf" > /dev/null 2>&1 < /dev/null
ln -s "$here/dovecot/master.pid" "$here/dovecot.pid"
keep dovecot

# Cyrus. It wants zones as calendar files, which no package brings. The tests need only these.
zone() { # name, summer offset, winter offset, start and rule of winter, start and rule of summer
    mkdir -p "$here/zones/$(dirname "$1")"
    printf '%s\r\n' BEGIN:VCALENDAR PRODID:-//InWatch//Test//EN VERSION:2.0 BEGIN:VTIMEZONE "TZID:$1" "X-LIC-LOCATION:$1" \
        BEGIN:STANDARD "TZOFFSETFROM:$2" "TZOFFSETTO:$3" "DTSTART:$4" "RRULE:$5" END:STANDARD \
        BEGIN:DAYLIGHT "TZOFFSETFROM:$3" "TZOFFSETTO:$2" "DTSTART:$6" "RRULE:$7" END:DAYLIGHT \
        END:VTIMEZONE END:VCALENDAR > "$here/zones/$1.ics"
    echo "+000000 +0000000 $1" >> "$here/zones/zones.tab"
}
zone America/New_York -0400 -0500 20071104T020000 "FREQ=YEARLY;BYMONTH=11;BYDAY=1SU" 20070311T020000 "FREQ=YEARLY;BYMONTH=3;BYDAY=2SU"
zone Europe/Berlin +0200 +0100 19961027T030000 "FREQ=YEARLY;BYMONTH=10;BYDAY=-1SU" 19960331T020000 "FREQ=YEARLY;BYMONTH=3;BYDAY=-1SU"
cat > "$here/imapd.conf" <<E
configdirectory: $here/cyrus
partition-default: $here/cyrus/spool
defaultpartition: default
admins: cyrus
allowplaintext: yes
sasl_pwcheck_method: auxprop
sasl_auxprop_plugin: sasldb
sasl_sasldb_path: $here/cyrus/sasldb2
sasl_mech_list: PLAIN
virtdomains: userid
defaultdomain: localhost
unixhierarchysep: yes
altnamespace: yes
autocreate_quota: 0
autocreate_inbox_folders: Drafts|Sent|Trash|Junk|Archive
xlist-drafts: Drafts
xlist-sent: Sent
xlist-trash: Trash
xlist-junk: Junk
xlist-archive: Archive
httpmodules: caldav
caldav_create_default: yes
conversations: yes
hashimapspool: yes
sievedir: $here/cyrus/sieve
zoneinfo_dir: $here/zones
servername: localhost
E
cat > "$here/cyrus.conf" <<E
START {
  recover cmd="/usr/lib/cyrus/bin/ctl_cyrusdb -C $here/imapd.conf -r"
}
SERVICES {
  imap cmd="/usr/lib/cyrus/bin/imapd -C $here/imapd.conf" listen="127.0.0.1:10144" prefork=1
  http cmd="/usr/lib/cyrus/bin/httpd -C $here/imapd.conf" listen="127.0.0.1:10080" prefork=1
}
EVENTS {
  checkpoint cmd="/usr/lib/cyrus/bin/ctl_cyrusdb -C $here/imapd.conf -c" period=30
}
E
echo "$password" | saslpasswd2 -p -c -f "$here/cyrus/sasldb2" -u example.com me
mkdir -p "$here"/cyrus/{db,socket,proc,log,msg,ptclient,spool,sieve,user,quota}
chown -R cyrus:mail "$here/cyrus"
/usr/lib/cyrus/bin/master -C "$here/imapd.conf" -M "$here/cyrus.conf" -p "$here/cyrus.pid" -d > /dev/null 2>&1 < /dev/null
keep cyrus

# Radicale
echo "$user:$password" > "$here/users"
"$py/bin/radicale" --server-hosts 127.0.0.1:10232 --auth-type htpasswd --auth-htpasswd-filename "$here/users" \
    --auth-htpasswd-encryption plain --storage-filesystem-folder "$here/radicale" > "$here/radicale.log" 2>&1 &
echo $! > "$here/radicale.pid"; keep radicale

# Takes messages and keeps each as a file.
cat > "$here/sink.py" <<E
import asyncio, itertools, pathlib
from aiosmtpd.controller import Controller
from aiosmtpd.smtp import AuthResult
n = itertools.count()
class Keep:
    async def handle_DATA(self, server, session, e):
        head = "\n".join("X-To: " + t for t in e.rcpt_tos) + "\n"
        pathlib.Path("$here/sink", f"{next(n)}.eml").write_bytes(head.encode() + e.content)
        return "250 taken"
def auth(server, session, envelope, mechanism, data):
    return AuthResult(success=data.password == b"$password")
c = Controller(Keep(), hostname="127.0.0.1", port=10025, authenticator=auth, auth_require_tls=False, auth_required=True, enable_SMTPUTF8=True)
c.start()
asyncio.new_event_loop().run_forever()
E
"$py/bin/python3" -I "$here/sink.py" > "$here/sink.log" 2>&1 &
echo $! > "$here/sink.pid"; keep sink
for port in $ports; do wait_for "$port" open; done
echo "export INWATCH_REAL_SERVERS=$here"
curl -s --noproxy '*' -u "$user:$password" -X MKCALENDAR "http://127.0.0.1:10232/$user/main/" -H "Content-Type: application/xml" --data \
    '<C:mkcalendar xmlns:D="DAV:" xmlns:C="urn:ietf:params:xml:ns:caldav"><D:set><D:prop><D:displayname>Main</D:displayname><C:supported-calendar-component-set><C:comp name="VEVENT"/></C:supported-calendar-component-set></D:prop></D:set></C:mkcalendar>'
# Cyrus makes the mailbox at the first sign-in, and has no calendars before that.
curl -s --noproxy '*' -o /dev/null -u "$user:$password" --login-options AUTH=PLAIN "imap://127.0.0.1:10144/"
