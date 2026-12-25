#!/bin/bash
# Test only the file browser and SFTP subsystem, without an SSH account.
set -eu
cd "$(dirname "$0")/../screenshots"
fixture=$(mktemp -d)
mkdir "$fixture/files" "$fixture/files/Documents" "$fixture/files/Projects"
cp ../README.md "$fixture/files/README.md"
cat > "$fixture/ssh" <<'END'
#!/bin/sh
cd "$(dirname "$0")/files" || exit 1
exec /usr/lib/openssh/sftp-server
END
chmod 700 "$fixture/ssh"
env -u WAYLAND_DISPLAY PATH="$fixture:$PATH" SIGNALMAST_SCREENSHOT=${1:-sftp} timeout 25 xvfb-run -a ../signalmast-term-linux
rm "$fixture/ssh" "$fixture/files/README.md"
rmdir "$fixture/files/Documents" "$fixture/files/Projects" "$fixture/files" "$fixture"
