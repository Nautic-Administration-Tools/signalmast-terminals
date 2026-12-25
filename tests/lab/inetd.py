"""A small inetd for tests: hands every connection on 127.0.0.1 to a real server program.

Run it with the Python of the Cygwin that holds the server:
    python3 inetd.py /usr/sbin/telnetd -h -E /path/to/login-program
It prints the port, and stops when its standard input closes.
"""
import os, signal, socket, sys, threading

listener = socket.socket()
listener.bind(("127.0.0.1", 0))
listener.listen(8)
signal.signal(signal.SIGCHLD, signal.SIG_IGN)
print(listener.getsockname()[1], flush=True)


def stop():
    while os.read(0, 256):
        pass
    os._exit(0)


threading.Thread(target=stop, daemon=True).start()
while True:
    client, peer = listener.accept()
    if os.fork() == 0:
        signal.signal(signal.SIGCHLD, signal.SIG_DFL)
        for number in (0, 1, 2):
            os.dup2(client.fileno(), number)
        listener.close()
        os.execv(sys.argv[1], sys.argv[1:])
    client.close()
