# SPDX-License-Identifier: AGPL-3.0-only
"""A small HTTP client that can send what browsers and libraries refuse to."""

import http.client
import json
import random
import threading
import time
import uuid
from urllib.parse import urlsplit

TIMEOUT = 30
UNSAFE = ("POST", "PUT", "PATCH", "DELETE")


def somebody():
    """The address of a new visitor, from the range set aside for tests."""
    return f"198.18.{random.randrange(256)}.{random.randrange(1, 255)}"


class Reply:
    def __init__(self, method, path, status, headers, body):
        self.method, self.path = method, path
        self.status, self.headers, self.body = status, headers, body

    def header(self, name):
        return next((v for k, v in self.headers if k.lower() == name.lower()), None)

    def all(self, name):
        return [v for k, v in self.headers if k.lower() == name.lower()]

    @property
    def text(self):
        return self.body.decode("utf-8", "replace")

    @property
    def json(self):
        try:
            return json.loads(self.body)
        except ValueError:
            return None

    @property
    def code(self):
        return self.json.get("code") if isinstance(self.json, dict) else None

    @property
    def ok(self):
        return 200 <= self.status < 300

    @property
    def refused(self):
        return 400 <= self.status < 500

    def cookie(self):
        """What a browser would send back."""
        return "; ".join(v.split(";", 1)[0] for v in self.all("set-cookie"))

    def __str__(self):
        code = f" {self.code}" if self.code else ""
        return f"{self.method} {self.path.split('?')[0]} answered {self.status}{code}"


class Client:
    """One server. Every answer is kept, so that a last check can look at them all."""

    def __init__(self, base):
        parts = urlsplit(base)
        self.address, self.port = parts.hostname, parts.port or 80
        self.replies = []
        self._lock = threading.Lock()

    def call(self, method, path, *, host=None, key=None, cookie=None, body=None,
             headers=None, idempotency=True, address=None, patient=True):
        """`body` is bytes, sent as they are, or anything else, sent as JSON.
        A header with the value None is left out.

        Lynerrum trusts this machine as its proxy, so each call can come from another
        `address`. When Lynerrum asks to wait, a `patient` call waits and tries again:
        limits have attacks of their own."""
        if patient:
            for _ in range(5):
                reply = self.call(method, path, host=host, key=key, cookie=cookie, body=body, headers=headers,
                                  idempotency=idempotency, address=address, patient=False)
                if reply.status != 429:
                    break
                time.sleep(min(int(reply.header("retry-after") or 1), 10))
            return reply
        send = {"Host": host or f"{self.address}:{self.port}", "X-Forwarded-For": address or somebody()}
        if key:
            send["Authorization"] = f"Bearer {key}"
        if cookie:
            send["Cookie"] = cookie
            if method in UNSAFE and not {"Origin", "Sec-Fetch-Site"} & set(headers or {}):
                # Every browser of today says that the page is the shop's own.
                send["Sec-Fetch-Site"] = "same-origin"
        if body is not None and not isinstance(body, bytes):
            body = json.dumps(body).encode()
        if body is not None:
            send["Content-Type"] = "application/json"
            send["Content-Length"] = str(len(body))
        elif method in ("POST", "PUT", "PATCH"):
            send["Content-Length"] = "0"
        if idempotency and method in ("POST", "PUT", "PATCH"):
            send["Idempotency-Key"] = idempotency if isinstance(idempotency, str) else str(uuid.uuid4())
        send.update(headers or {})
        connection = http.client.HTTPConnection(self.address, self.port, timeout=TIMEOUT)
        # The library refuses unusual paths. Sending them is the point here.
        connection._validate_path = lambda url: None
        try:
            connection.putrequest(method, path, skip_host=True, skip_accept_encoding=True)
            for name, value in send.items():
                for one in value if isinstance(value, list) else [value]:
                    if one is not None:
                        connection.putheader(name, one)
            connection.endheaders()
            if body:
                try:
                    connection.send(body)
                except (BrokenPipeError, ConnectionResetError):
                    pass  # Refused before it was all sent. The answer may still be there.
            answer = connection.getresponse()
            reply = Reply(method, path, answer.status, answer.getheaders(), answer.read())
        finally:
            connection.close()
        with self._lock:
            self.replies.append(reply)
        return reply


def together(jobs):
    """Runs functions at the same moment and returns their results in order."""
    barrier = threading.Barrier(len(jobs))
    results = [None] * len(jobs)

    def run(index, job):
        barrier.wait()
        try:
            results[index] = job()
        except OSError as error:
            results[index] = error

    threads = [threading.Thread(target=run, args=pair) for pair in enumerate(jobs)]
    for thread in threads:
        thread.start()
    for thread in threads:
        thread.join()
    broken = [r for r in results if isinstance(r, OSError)]
    if broken:
        raise broken[0]
    return results
