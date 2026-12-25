# An OpenSSH server for the ignored Mosh and X11 forwarding tests. It runs as the current user
# under Cygwin with mosh and xauth, on 127.0.0.1 only, with its own keys and configuration.
# Usage: bash login.sh FOLDER PORT   Create FOLDER/id with the ssh-keygen of Windows first:
# the OpenSSH client of Windows refuses keys with the permissions of Cygwin.
export PATH=/usr/bin:/usr/sbin
cd "$(cygpath -u "$1")" || exit 1
[ -f host ] || ssh-keygen -q -t ed25519 -N '' -f host
cat > config <<X
Port $2
ListenAddress 127.0.0.1
HostKey "$PWD/host"
PidFile "$PWD/pid"
AuthorizedKeysFile "$PWD/id.pub"
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
X11Forwarding yes
X11UseLocalhost yes
X11DisplayOffset 50
XAuthLocation /usr/bin/xauth
X
exec /usr/sbin/sshd -D -e -f "$PWD/config"
