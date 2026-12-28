"""Needs no bloodbox server. `python3 -m unittest tests.test_unit` runs only these."""

import io
import json
import os
import threading
import unittest
from collections.abc import Iterator
from contextlib import contextmanager
from http.server import BaseHTTPRequestHandler, HTTPServer
from unittest import mock

from bloodbox import Bloodbox, BloodboxError, Secret, Snapshot
from bloodbox.mcp import TOOLS, TYPES, VERSIONS, answer, main, serve

SANDBOX = {"id": "s1", "name": "demo", "state": "running", "reason": "", "expires_at": ""}
SNAPSHOT = {
    "id": "p1", "name": "ready", "created_at": "", "image": "default", "cpus": 1, "memory_mb": 256, "internet": True, "allow_hosts": [],
}


class Stub:
    """Gives prepared answers, the last one again and again, and remembers what was asked."""

    def __init__(self, *answers: tuple[int, object]) -> None:
        self.answers = list(answers)
        self.headers: dict[str, str] = {}
        self.asked: list[str] = []
        self.bodies: list[bytes] = []
        self.url = ""

    @property
    def sent(self) -> object:
        """The last body."""
        return json.loads(self.bodies[-1])


@contextmanager
def stub(*answers: tuple[int, object], headers: dict[str, str] | None = None) -> Iterator[Stub]:
    found = Stub(*answers)
    found.headers = headers or {}

    class Handler(BaseHTTPRequestHandler):
        def handle_one_request(self) -> None:
            self.raw_requestline = self.rfile.readline()
            if not self.raw_requestline or not self.parse_request():
                return
            found.asked.append(f"{self.command} {self.path}")
            found.bodies.append(self.rfile.read(int(self.headers.get("Content-Length", 0))))
            status, content = found.answers.pop(0) if len(found.answers) > 1 else found.answers[0]
            body = content if isinstance(content, bytes) else json.dumps(content).encode()
            self.send_response(status)
            for name, value in found.headers.items():
                self.send_header(name, value)
            self.send_header("Content-Length", str(len(body)))
            self.end_headers()
            self.wfile.write(body)

        def log_message(self, *_: object) -> None:
            pass

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = threading.Thread(target=server.serve_forever, args=(0.01,))
        thread.start()
        found.url = f"http://127.0.0.1:{server.server_port}"
        try:
            yield found
        finally:
            server.shutdown()
            thread.join()


class Connection(unittest.TestCase):
    def test_the_key_never_travels_in_the_clear(self) -> None:
        refused = (
            "http://10.0.0.1", "http://localhost.example.com", "http://127.0.0.1.example.com",
            "http://localhost@example.com", "ftp://localhost", "localhost:8080",
        )
        for url in refused:
            with self.subTest(url), self.assertRaisesRegex(ValueError, "https://"):
                Bloodbox(url, "key")
        for url in ("https://example.com", "http://localhost:8080", "http://127.0.0.1:8080", "http://[::1]:8080"):
            with self.subTest(url):
                Bloodbox(url, "key")

    def test_settings_come_from_the_environment_unless_they_are_passed(self) -> None:
        with mock.patch.dict(os.environ, clear=True), self.assertRaisesRegex(ValueError, "BLOODBOX_API_KEY"):
            Bloodbox()
        with stub((200, [])) as server:
            with mock.patch.dict(os.environ, {"BLOODBOX_URL": f"{server.url}/", "BLOODBOX_API_KEY": "key"}, clear=True):
                Bloodbox().list()
            with mock.patch.dict(os.environ, {"BLOODBOX_URL": "http://example.com"}, clear=True):
                Bloodbox(server.url, "key").list()
            self.assertEqual(server.asked, ["GET /v1/sandboxes"] * 2)

    def test_redirects_are_not_followed(self) -> None:
        for status in (301, 302, 303, 307, 308):
            with self.subTest(status), stub((status, b""), headers={"Location": "/elsewhere"}) as server:
                with self.assertRaises(BloodboxError) as refused:
                    Bloodbox(server.url, "key").list()
                self.assertEqual((refused.exception.status, refused.exception.code), (status, "unknown"))
                self.assertEqual(server.asked, ["GET /v1/sandboxes"])

    def test_a_local_server_is_asked_without_a_proxy(self) -> None:
        with stub((200, [])) as proxy, stub((200, [])) as server:
            with mock.patch.dict(os.environ, {"http_proxy": proxy.url, "no_proxy": ""}):
                Bloodbox(server.url, "key").list()
            self.assertEqual((proxy.asked, server.asked), ([], ["GET /v1/sandboxes"]))

    def test_refusals_become_errors_with_the_servers_code(self) -> None:
        cases: list[tuple[int, object, str, str]] = [
            (409, {"code": "paused", "message": "it is paused"}, "paused", "it is paused"),
            # Something in between answered, such as a proxy.
            (502, b"<html>Bad Gateway</html>", "unknown", "the server answered 502"),
            (500, b"", "unknown", "the server answered 500"),
            (500, b"\xff", "unknown", "the server answered 500"),
            (500, ["code"], "unknown", "the server answered 500"),
            (500, None, "unknown", "the server answered 500"),
        ]
        for status, content, code, message in cases:
            with self.subTest(content=content), stub((status, content)) as server:
                with self.assertRaises(BloodboxError) as refused:
                    Bloodbox(server.url, "key").list()
                error = refused.exception
                self.assertEqual((error.status, error.code, str(error)), (status, code, message))


class Requests(unittest.TestCase):
    def test_ids_and_paths_are_encoded(self) -> None:
        with stub((200, {**SANDBOX, "id": "a/b?c#d"}), (200, b"")) as server:
            sandbox = Bloodbox(server.url, "key").get("a/b?c#d")
            sandbox.read("/work/a b&c=é?#%2F+")
            sandbox.write("/work/x", b"\x00\xff")
            Bloodbox(server.url, "key").delete_snapshot("../sandboxes/s1")
            self.assertEqual(server.asked, [
                "GET /v1/sandboxes/a%2Fb%3Fc%23d",
                "GET /v1/sandboxes/a%2Fb%3Fc%23d/files?path=%2Fwork%2Fa%20b%26c%3D%C3%A9%3F%23%252F%2B",
                "PUT /v1/sandboxes/a%2Fb%3Fc%23d/files?path=%2Fwork%2Fx",
                "DELETE /v1/snapshots/..%2Fsandboxes%2Fs1",
            ])
            self.assertEqual(server.bodies[2], b"\x00\xff")

    def test_only_what_was_chosen_is_sent(self) -> None:
        with stub((200, SANDBOX)) as server:
            client = Bloodbox(server.url, "key")
            client.create()
            self.assertEqual(server.sent, {})
            # False, 0 and an empty list are choices too.
            client.create(internet=False, timeout_minutes=0, allow_hosts=[])
            self.assertEqual(server.sent, {"internet": False, "timeout_minutes": 0, "allow_hosts": []})
            client.create(snapshot=Snapshot(**SNAPSHOT), secrets=[Secret("a.com", "X-Key", "hidden")])
            self.assertEqual(server.sent, {"snapshot": "p1", "secrets": [{"host": "a.com", "header": "X-Key", "value": "hidden"}]})

    def test_fields_from_a_newer_server_are_ignored(self) -> None:
        with stub((200, [{**SNAPSHOT, "new": 1}])) as server:
            self.assertEqual(Bloodbox(server.url, "key").snapshots(), [Snapshot(**SNAPSHOT)])

    def test_following_a_program_reads_all_of_its_output(self) -> None:
        def part(output: str, next_offset: int, running: bool) -> tuple[int, object]:
            return 200, {"id": 1, "command": "x", "running": running, "exit_code": None, "output": output, "offset": 0, "next_offset": next_offset}

        # No output yet doesn't mean that it ended, and the end can come with output that isn't the last.
        with stub((200, SANDBOX), part("a", 1, True), part("", 1, True), part("b", 2, False), part("", 2, False)) as server:
            sandbox = Bloodbox(server.url, "key").get("s1")
            self.assertEqual(list(sandbox.follow(1)), ["a", "b"])
            self.assertEqual([asked.split("offset=")[1].split("&")[0] for asked in server.asked[1:]], ["0", "1", "1", "2"])

    def test_a_sandbox_is_deleted_even_when_its_block_fails(self) -> None:
        with stub((200, SANDBOX)) as server:
            with self.assertRaises(KeyError), Bloodbox(server.url, "key").create():
                raise KeyError
            self.assertEqual(server.asked, ["POST /v1/sandboxes", "DELETE /v1/sandboxes/s1"])


class Agent(unittest.TestCase):
    """The MCP server, without starting a process."""

    # Nothing listens there, so a test fails if it sends something by accident.
    nowhere = Bloodbox("http://127.0.0.1:1", "key")

    def ask(self, method: str, server: Bloodbox = nowhere, **params: object) -> dict:
        reply = answer(server, {"jsonrpc": "2.0", "id": "x", "method": method, "params": params})
        assert reply is not None
        self.assertEqual((reply["jsonrpc"], reply["id"]), ("2.0", "x"))
        return reply

    def use(self, server: Bloodbox, tool: str, **args: object) -> tuple[str, bool]:
        result = self.ask("tools/call", server, name=tool, arguments=args)["result"]
        return result["content"][0]["text"], result["isError"]

    def talk(self, text: str) -> list:
        sink = io.StringIO()
        serve(self.nowhere, io.StringIO(text), sink)
        return [json.loads(line) for line in sink.getvalue().splitlines()]

    def test_initialize_agrees_on_a_version(self) -> None:
        for asked in VERSIONS:
            self.assertEqual(self.ask("initialize", protocolVersion=asked)["result"]["protocolVersion"], asked)
        for asked in ("1999-01-01", None, ["2025-06-18"]):
            result = self.ask("initialize", protocolVersion=asked)["result"]
            self.assertEqual(result["protocolVersion"], VERSIONS[0])
        self.assertEqual((result["serverInfo"]["name"], result["capabilities"]), ("bloodbox", {"tools": {}}))

    def test_every_tool_describes_its_arguments(self) -> None:
        tools = self.ask("tools/list")["result"]["tools"]
        self.assertEqual([tool["name"] for tool in tools], list(TOOLS))
        for tool in tools:
            with self.subTest(tool["name"]):
                schema = tool["inputSchema"]
                self.assertTrue(tool["description"])
                self.assertEqual(schema["type"], "object")
                self.assertLessEqual(set(schema["required"]), set(schema["properties"]))
                self.assertLessEqual({one["type"] for one in schema["properties"].values()}, set(TYPES))

    def test_unknown_methods_and_tools_are_errors(self) -> None:
        self.assertEqual(self.ask("resources/list")["error"]["code"], -32601)
        self.assertEqual(self.ask("tools/call", name="rm")["error"]["code"], -32602)
        self.assertEqual(self.ask("tools/call")["error"]["code"], -32602)

    def test_notifications_and_answers_get_no_reply(self) -> None:
        self.assertEqual(self.talk(
            '{"jsonrpc": "2.0", "method": "notifications/initialized"}\n'
            '{"jsonrpc": "2.0", "method": "tools/call", "params": {"name": "list_sandboxes"}}\n'
            '{"jsonrpc": "2.0", "id": 1, "result": {}}\n'
            '{"jsonrpc": "2.0", "id": 1, "error": {}}\n'
            '[{"jsonrpc": "2.0", "method": "notifications/initialized"}]\n'
            "\n"
        ), [])

    def test_malformed_input_is_answered_and_the_next_message_still_works(self) -> None:
        cases = (("{", -32700), ("[" * 200_000, -32700), ("5", -32600), ("null", -32600), ("[]", -32600), ('{"id": 1}', -32600))
        for line, code in cases:
            with self.subTest(line[:10]):
                bad, good = self.talk(line + '\n{"jsonrpc": "2.0", "id": 2, "method": "ping"}\n')
                self.assertEqual((bad["id"], bad["error"]["code"]), (None, code))
                self.assertEqual(good, {"jsonrpc": "2.0", "id": 2, "result": {}})

    def test_messages_are_utf_8_whatever_the_locale_is(self) -> None:
        sent = b'{"id": "\xff", "method": "ping"}\n' + '{"id": "é", "method": "ping"}\n'.encode()
        for encoding in ("utf-8", "latin-1", "utf-16"):
            with self.subTest(encoding):
                sink = io.BytesIO()
                source, output = io.TextIOWrapper(io.BytesIO(sent), encoding), io.TextIOWrapper(sink, encoding)
                settings = mock.patch.dict(os.environ, {"BLOODBOX_URL": "", "BLOODBOX_API_KEY": "key"})
                with settings, mock.patch("sys.stdin", source), mock.patch("sys.stdout", output):
                    main()
                bad, good = [json.loads(line) for line in sink.getvalue().decode().splitlines()]
                self.assertEqual((bad["id"], bad["error"]["code"]), (None, -32700))
                self.assertEqual(good, {"jsonrpc": "2.0", "id": "é", "result": {}})

    def test_arguments_can_be_left_out_but_have_to_be_an_object(self) -> None:
        with stub((200, [])) as server:
            client = Bloodbox(server.url, "key")
            for wrong in ([], "", 0, False, None, [1]):
                with self.subTest(wrong):
                    self.assertEqual(self.ask("tools/call", client, name="list_sandboxes", arguments=wrong)["error"]["code"], -32602)
            self.assertEqual(server.asked, [])
            self.assertFalse(self.ask("tools/call", client, name="list_sandboxes")["result"]["isError"])

    def test_wrong_arguments_are_tool_errors_that_name_the_mistake(self) -> None:
        self.assertEqual(self.use(self.nowhere, "read_file", path="/a", mode="r"), ("missing: ['sandbox_id'], unknown: ['mode']", True))
        self.assertEqual(self.use(self.nowhere, "share_port", sandbox_id="s1", port="80"), ("port has to be of type integer", True))

    def test_a_refusal_is_a_tool_error_with_the_servers_message(self) -> None:
        with stub((404, {"code": "not_found", "message": "no such sandbox"})) as server:
            self.assertEqual(self.use(Bloodbox(server.url, "key"), "pause_sandbox", sandbox_id="a/b"), ("no such sandbox", True))
            self.assertEqual(server.asked, ["GET /v1/sandboxes/a%2Fb"])

    def test_an_agent_sees_only_what_it_needs(self) -> None:
        with stub((200, [{**SANDBOX, "secrets": [{"host": "a.com", "header": "X-Key"}]}])) as server:
            text, failed = self.use(Bloodbox(server.url, "key"), "list_sandboxes")
        self.assertEqual((json.loads(text), failed), ([SANDBOX], False))


if __name__ == "__main__":
    unittest.main()
