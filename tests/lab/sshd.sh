# A real OpenSSH server for the ignored SFTP test in crates/files/src/sftp/server_tests.rs. It runs as the
# current user under Cygwin, on 127.0.0.1 only, with its own keys and configuration.
# Usage: CYGWIN/bin/bash.exe sshd.sh FOLDER PORT
# First make two keys in FOLDER with the ssh-keygen of Windows (System32/OpenSSH). Windows ssh
# refuses keys that Git or Cygwin made in a folder that others can read.
#   ssh-keygen -t ed25519 -N "" -f FOLDER/id
#   ssh-keygen -t ed25519 -N "lab passphrase" -f FOLDER/locked
# FOLDER/known is the known hosts file for SIGNALMAST_TEST_KNOWN_HOSTS.
# Creating FOLDER/drop ends all sessions. Creating FOLDER/stop ends the server.
export PATH=/usr/bin:/usr/sbin
cd "$(cygpath -u "$1")" || exit 1
rm -f drop stop pid
[ -f host ] || ssh-keygen -q -t ed25519 -N '' -f host
cat id.pub locked.pub > authorized
echo "[127.0.0.1]:$2 $(cut -d' ' -f1,2 host.pub)" > known
echo "$2" > port
rm -rf tree && mkdir -p tree/x/sub tree/keep
for f in x/a x/sub/b keep/safe; do printf old > tree/$f; touch -d @1700000000 tree/$f; done
ln -s "$PWD/tree/keep" tree/x/out
ln -s "$PWD/tree/x" tree/x/sub/up
ln -s /proc/version tree/version
cygpath -u "$PWD/tree" > remote
cat > config <<X
Port $2
ListenAddress 127.0.0.1
HostKey "$PWD/host"
PidFile "$PWD/pid"
AuthorizedKeysFile "$PWD/authorized"
StrictModes no
PasswordAuthentication no
KbdInteractiveAuthentication no
AllowTcpForwarding no
Subsystem sftp /usr/sbin/sftp-server
X
/usr/sbin/sshd -t -f config || exit 1
/usr/sbin/sshd -D -e -f config &
server=$!
while [ ! -f stop ] && kill -0 $server 2>/dev/null; do
    if [ -f drop ]; then
        # Every descendant of this server, and nothing else.
        kill -9 $(ps -ef | awk -v s=$server '{up[$2] = $3} END {
            for (p in up) for (q = up[p]; q > 1; q = up[q]) if (q == s) {print p; break}}')
        rm -f drop
    fi
    sleep 0.3
done
kill $server
