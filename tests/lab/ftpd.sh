# GNU inetutils ftpd for the ignored test live_gnu_ftpd in crates/files/src/sftp/server_tests.rs.
# Usage, from Git Bash: bash ftpd.sh CYGWIN FOLDER PORT
# CYGWIN is a Cygwin folder with the packages inetutils-server and python39. FOLDER becomes a
# small Cygwin of its own, so that the account of the anonymous user stays out of the real one.
# The server listens on 127.0.0.1 only and has no password. Start it again for every run.
set -e
root=$(cygpath -m "$1") lab=$(cygpath -m "$2") port=$3
mkdir -p "$lab"/{bin,usr/sbin,etc,tmp,dev,home/ftp}
cp "$root"/bin/{bash,python3.9,ls,ln,mkdir,touch,rm,cygpath}.exe "$root"/bin/*.dll "$lab/bin/"
cp "$root/usr/sbin/ftpd.exe" "$lab/usr/sbin/"
# The anonymous user is the current Windows user.
sid=$(MSYS2_ARG_CONV_EXCL='*' "$SYSTEMROOT/System32/whoami.exe" /user | tail -1 | tr -d '\r' | awk '{print $2}')
printf 'passwd: files\ngroup: files\n' > "$lab/etc/nsswitch.conf"
printf 'ftp:*:11111:22222:U-lab,%s:/home/ftp:/bin/bash\n' "$sid" > "$lab/etc/passwd"
printf 'lab:%s-513:22222:\n' "${sid%-*}" > "$lab/etc/group"
printf 'none /cygdrive cygdrive binary,posix=0,user 0 0\n' > "$lab/etc/fstab"
printf '/bin/bash\n' > "$lab/etc/shells"
cat > "$lab/inetd.py" <<'X'
import os, socket, sys

s = socket.socket()
s.bind(("127.0.0.1", int(sys.argv[1])))
s.listen(20)
while True:
    c, _ = s.accept()
    if os.fork() == 0:
        os.dup2(c.fileno(), 0)
        os.dup2(c.fileno(), 1)
        os.execv("/usr/sbin/ftpd", ["ftpd", "-A", "-4"])
    c.close()
    try:
        while os.waitpid(-1, os.WNOHANG)[0]:
            pass
    except ChildProcessError:
        pass
X
cat > "$lab/start.sh" <<'X'
export PATH=/bin PYTHONDONTWRITEBYTECODE=1
export PYTHONHOME="$(cygpath -u "$2")"
cd /home/ftp && rm -rf files && mkdir -p files/x/sub files/keep files/drop && cd files
for f in x/a x/sub/b keep/safe; do printf old > $f; touch -d @1700000000 $f; done
ln -s ../keep x/out
ln -s ../../x x/sub/up
echo "$1" > /port
exec python3.9 /inetd.py "$1"
X
exec "$lab/bin/bash.exe" "$lab/start.sh" "$port" "$root"
