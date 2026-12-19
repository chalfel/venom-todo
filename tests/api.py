#!/usr/bin/env python3
"""Black-box tests: start the app and use its API over real sockets.

    python3 tests/api.py PATH_TO_TODO

They expect PostgreSQL on 127.0.0.1:55433, with user, password and database
`todo`, which shim/test.sh starts. DATABASE_HOST and DATABASE_PORT name another place.
"""
import http.client
import json
import os
import signal
import subprocess
import sys
import threading
import time
import unittest

PORT = 8089
BINARY = None
ENVIRONMENT = dict(os.environ, PORT=str(PORT), THREADS="4", POOL_SIZE="2")
ENVIRONMENT.setdefault("DATABASE_PORT", "55433")


def call(method, path, body=None, raw=None):
    """One request on a connection of its own, as (status, decoded body)."""
    connection = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
    try:
        payload = raw if raw is not None else (json.dumps(body).encode() if body is not None else None)
        connection.request(method, path, body=payload)
        response = connection.getresponse()
        text = response.read()
        return response.status, (json.loads(text) if text else None)
    finally:
        connection.close()


def start():
    process = subprocess.Popen([BINARY], env=ENVIRONMENT)
    for _ in range(400):
        try:
            if call("GET", "/health")[0] == 200:
                return process
        except OSError:
            time.sleep(0.05)
    process.kill()
    raise RuntimeError("the app did not start")


class Api(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.process = start()

    @classmethod
    def tearDownClass(cls):
        cls.process.terminate()
        cls.process.wait()

    def tearDown(self):
        self.assertIsNone(self.process.poll(), "the app died")

    def create(self, title):
        status, todo = call("POST", "/todos", {"title": title})
        self.assertEqual(status, 201)
        return todo

    def test_health(self):
        self.assertEqual(call("GET", "/health"), (200, {"status": "ok"}))

    def test_create_and_show(self):
        todo = self.create("write the tests")
        self.assertEqual(todo["title"], "write the tests")
        self.assertIs(todo["done"], False)
        self.assertRegex(todo["created_at"], r"^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$")
        self.assertEqual(call("GET", "/todos/%d" % todo["id"]), (200, todo))

    def test_ids_grow(self):
        first = self.create("one")
        second = self.create("two")
        self.assertGreater(second["id"], first["id"])

    def test_list_has_what_was_created_in_order(self):
        made = [self.create("item %d" % i) for i in range(5)]
        status, todos = call("GET", "/todos")
        self.assertEqual(status, 200)
        ids = [todo["id"] for todo in todos]
        self.assertEqual(ids, sorted(ids))
        for todo in made:
            self.assertIn(todo, todos)

    def test_update_title_and_done(self):
        todo = self.create("before")
        status, changed = call("PATCH", "/todos/%d" % todo["id"], {"done": True})
        self.assertEqual((status, changed["done"], changed["title"]), (200, True, "before"))
        status, changed = call("PATCH", "/todos/%d" % todo["id"], {"title": "after"})
        self.assertEqual((status, changed["done"], changed["title"]), (200, True, "after"))
        status, changed = call("PATCH", "/todos/%d" % todo["id"], {"title": "both", "done": False})
        self.assertEqual((status, changed["done"], changed["title"]), (200, False, "both"))
        self.assertEqual(call("GET", "/todos/%d" % todo["id"])[1], changed)

    def test_filter_by_done(self):
        open_one = self.create("still open")
        done_one = self.create("finished")
        call("PATCH", "/todos/%d" % done_one["id"], {"done": True})
        done_ids = [todo["id"] for todo in call("GET", "/todos?done=true")[1]]
        open_ids = [todo["id"] for todo in call("GET", "/todos?done=false")[1]]
        self.assertIn(done_one["id"], done_ids)
        self.assertNotIn(open_one["id"], done_ids)
        self.assertIn(open_one["id"], open_ids)
        self.assertNotIn(done_one["id"], open_ids)

    def test_delete(self):
        todo = self.create("to be removed")
        self.assertEqual(call("DELETE", "/todos/%d" % todo["id"]), (204, None))
        self.assertEqual(call("GET", "/todos/%d" % todo["id"])[0], 404)
        self.assertEqual(call("DELETE", "/todos/%d" % todo["id"])[0], 404)
        self.assertEqual(call("PATCH", "/todos/%d" % todo["id"], {"done": True})[0], 404)

    def test_unknown_ids_are_404(self):
        for path in ("/todos/999999999999", "/todos/abc", "/todos/-1", "/todos/1e3", "/todos/" + "9" * 30):
            status, body = call("GET", path)
            self.assertEqual(status, 404, path)
            self.assertIn("error", body)

    def test_unknown_routes_are_404(self):
        self.assertEqual(call("GET", "/nope")[0], 404)
        self.assertEqual(call("PUT", "/todos")[0], 404)

    def test_titles_survive_the_round_trip(self):
        for title in (
            'quotes " and \\ backslashes',
            "ação, naïve, 日本語, 🐍",
            "a tab\there and a line\nbreak",
            "'; drop table todos; --",
            "<script>alert(1)</script>",
            "x" * 500,
        ):
            todo = self.create(title)
            self.assertEqual(todo["title"], title)
            self.assertEqual(call("GET", "/todos/%d" % todo["id"])[1]["title"], title)

    def test_escapes_are_read(self):
        raw = b'{"title": "snake \\ud83d\\udc0d and \\u00e9 and \\"quotes\\" \\/"}'
        status, todo = call("POST", "/todos", raw=raw)
        self.assertEqual((status, todo["title"]), (201, 'snake 🐍 and é and "quotes" /'))

    def test_title_is_trimmed(self):
        self.assertEqual(self.create("  padded  ")["title"], "padded")

    def test_bad_bodies_are_422(self):
        for raw in (
            b"",
            b"not json",
            b"[]",
            b'{"title": "unfinished',
            b'{"title": 5}',
            b'{"title": null}',
            b'{"title": ""}',
            b'{"title": "   "}',
            b'{"done": true}',
            b'{"title": "x"} trailing',
            b'{"title": ["x"]}',
            b'{"title": "bad \\x escape"}',
            b'{"title": "half a pair \\ud83d"}',
            b'{"title": "zero \\u0000 byte"}',
            b'{"title": "\xff\xfe"}',
            json.dumps({"title": "x" * 501}).encode(),
        ):
            status, body = call("POST", "/todos", raw=raw)
            self.assertEqual(status, 422, raw)
            self.assertIn("error", body)

    def test_bad_updates_are_422(self):
        todo = self.create("unchanged")
        for body in ({}, {"done": "yes"}, {"title": 1}, {"other": 1}):
            self.assertEqual(call("PATCH", "/todos/%d" % todo["id"], body)[0], 422, body)
        self.assertEqual(call("GET", "/todos/%d" % todo["id"])[1], todo)

    def test_unknown_fields_are_ignored(self):
        status, todo = call("POST", "/todos", {"title": "extra", "id": 1, "note": "ignored", "n": 1.5e3})
        self.assertEqual((status, todo["title"]), (201, "extra"))
        self.assertNotEqual(todo["id"], 1)

    def test_a_body_over_the_limit_is_refused(self):
        connection = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
        try:
            connection.request("POST", "/todos", body=b'{"title": "' + b"x" * 100_000 + b'"}')
            self.assertGreaterEqual(connection.getresponse().status, 400)
        except OSError:
            pass
        finally:
            connection.close()

    def test_keep_alive(self):
        connection = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
        for i in range(50):
            connection.request("POST", "/todos", body=json.dumps({"title": "kept %d" % i}))
            response = connection.getresponse()
            todo = json.loads(response.read())
            self.assertEqual(response.status, 201)
            connection.request("GET", "/todos/%d" % todo["id"])
            response = connection.getresponse()
            self.assertEqual(json.loads(response.read()), todo)
        connection.close()

    def test_many_clients_at_once(self):
        """More clients than database connections: they share the pools."""
        failures = []
        ids = []

        def client(number):
            try:
                connection = http.client.HTTPConnection("127.0.0.1", PORT, timeout=20)
                for i in range(20):
                    title = "client %d item %d" % (number, i)
                    connection.request("POST", "/todos", body=json.dumps({"title": title}))
                    response = connection.getresponse()
                    todo = json.loads(response.read())
                    if response.status != 201 or todo["title"] != title:
                        failures.append((response.status, todo))
                    connection.request("PATCH", "/todos/%d" % todo["id"], body=json.dumps({"done": True}))
                    response = connection.getresponse()
                    changed = json.loads(response.read())
                    if response.status != 200 or changed["title"] != title or not changed["done"]:
                        failures.append((response.status, changed))
                    ids.append(todo["id"])
                connection.close()
            except Exception as error:  # noqa: BLE001
                failures.append(error)

        threads = [threading.Thread(target=client, args=(n,)) for n in range(64)]
        for thread in threads:
            thread.start()
        for thread in threads:
            thread.join()
        self.assertEqual(failures, [])
        self.assertEqual(len(set(ids)), 64 * 20)


class Stopping(unittest.TestCase):
    def test_sigterm_stops_cleanly(self):
        process = start()
        try:
            self.assertEqual(call("POST", "/todos", {"title": "before stopping"})[0], 201)
            process.send_signal(signal.SIGTERM)
            self.assertEqual(process.wait(timeout=15), 0)
            with self.assertRaises(OSError):
                call("GET", "/health")
        finally:
            process.kill()
            process.wait()

    def test_it_gives_up_without_a_database(self):
        environment = dict(ENVIRONMENT, DATABASE_PORT="1")
        process = subprocess.Popen([BINARY], env=environment, stdout=subprocess.DEVNULL)
        try:
            self.assertEqual(process.wait(timeout=30), 1)
        finally:
            process.kill()
            process.wait()


if __name__ == "__main__":
    BINARY = sys.argv.pop(1)
    unittest.main(verbosity=1)
