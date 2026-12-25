"""SSH server on 127.0.0.1 that sends a sixel picture and an inline image, for the ignored test
pictures_pass_openssh. It accepts every login, prints its port and stops after five minutes."""
import asyncio
import base64
import pathlib

import asyncssh

ICON = pathlib.Path(__file__).parents[2] / "assets" / "signalmast-term.png"


async def show(process):
    async def ask(query):
        process.stdout.write(query)
        answer = ""
        # Every answer to these queries ends with a letter.
        while not answer[-1:].isalpha():
            answer += await asyncio.wait_for(process.stdin.read(100), 20)
        return answer.replace("\x1b[", "")

    answers = f"{await ask(chr(27) + '[c')} {await ask(chr(27) + '[16t')}"
    process.stdout.write(f"answers {answers}\r\nbefore\r\n")
    start = int((await ask("\x1b[6n")).split(";")[0])
    rows = "".join("#1!40~-" for _ in range(12))
    process.stdout.write(f'\x1bPq"1;1;40;72#1;2;100;0;0{rows}\x1b\\')
    end = int((await ask("\x1b[6n")).split(";")[0])
    icon = base64.b64encode(ICON.read_bytes()).decode()
    process.stdout.write(f"\r\nafter\r\n\x1b]1337;File=inline=1;height=3:{icon}\x07")
    process.stdout.write(f"\r\nmoved {end - start}\r\nend\r\n")
    process.exit(0)


class Server(asyncssh.SSHServer):
    def begin_auth(self, username):
        return False


async def main():
    server = await asyncssh.create_server(
        Server,
        "127.0.0.1",
        0,
        server_host_keys=[asyncssh.generate_private_key("ssh-ed25519")],
        process_factory=show,
        line_editor=False,
    )
    print(server.sockets[0].getsockname()[1], flush=True)
    await asyncio.sleep(300)


asyncio.run(main())
