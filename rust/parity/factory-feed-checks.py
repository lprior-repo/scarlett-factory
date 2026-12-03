"""Exercise the loopback feed while the card PATCH fixture server is running."""

import contextlib
import json
import sys
from http.client import HTTPConnection


HOST = "127.0.0.1"
PROJECT = "a1000000-0000-4000-8000-000000000001"
OTHER = "a1000000-0000-4000-8000-000000000002"
FOREIGN = "a1000000-0000-4000-8000-000000000007"
ABSENT = "a1000000-0000-4000-8000-ffffffffffff"
CARD = "72000000-0000-4000-8000-000000000012"
MANUAL = "72000000-0000-4000-8000-000000000011"
CARDS = f"/web/factory/projects/{PROJECT}/work-items"
FRAME = b"event: feed\ndata: {}\n\n"


def get_feed(project):
    return f"/web/factory/projects/{project}/feed-events"


def request(port, method, path, status, body=None, headers=None):
    with contextlib.closing(HTTPConnection(HOST, port, timeout=5)) as http:
        http.request(method, path, body, headers or {})
        with http.getresponse() as response:
            payload = response.read()
            assert response.status == status, (method, path, response.status, payload)
            return response.headers, payload


@contextlib.contextmanager
def subscriber(port, project, last_event_id=None):
    headers = {"Accept": "text/event-stream"}
    if last_event_id is not None:
        headers["Last-Event-ID"] = last_event_id
    with contextlib.closing(HTTPConnection(HOST, port, timeout=5)) as http:
        http.request("GET", get_feed(project), headers=headers)
        with http.getresponse() as response:
            assert response.status == 200, (project, response.status)
            for name, value in {
                "Content-Type": "text/event-stream",
                "Cache-Control": "no-cache",
                "Transfer-Encoding": "chunked",
                "Connection": "keep-alive",
            }.items():
                assert response.getheader(name) == value, (name, response.getheaders())
            assert response.readline() + response.readline() == b": ping\n\n", project
            yield http, response


def expect_no_frame(sub, context):
    http, response = sub
    http.sock.settimeout(0.3)
    try:
        line = response.readline()
    except TimeoutError:
        return
    raise AssertionError((context, line))


def patch(port, body, status=200, card=CARD):
    return request(
        port, "PATCH", f"/web/factory/work-items/{card}", status, json.dumps(body),
        {"Content-Type": "application/json", "Origin": f"http://{HOST}:{port}"},
    )[1]


def conditional(port, etag, status):
    return request(port, "GET", CARDS, status, headers={"If-None-Match": etag})


def main(port):
    for project in ("invalid", FOREIGN, ABSENT):
        _, body = request(port, "GET", get_feed(project), 404)
        assert json.loads(body) == {"error": "Project not found"}, body

    old_headers, _ = request(port, "GET", CARDS, 200)
    old_tag = old_headers["ETag"]
    assert old_tag and conditional(port, old_tag, 304)[1] == b""
    title = "Live feed title"
    with subscriber(port, PROJECT) as (_, first), subscriber(port, PROJECT) as (_, second), \
            subscriber(port, OTHER) as other:
        assert json.loads(patch(port, {"title": title}))["workItem"]["title"] == title
        for response in (first, second):
            assert response.readline() + response.readline() + response.readline() == FRAME
        expect_no_frame(other, "another local project must not receive the edit")
        after, body = conditional(port, old_tag, 200)
        card = next(card for card in json.loads(body)["workItems"] if card["id"] == CARD)
        assert card["title"] == title
        new_tag = after["ETag"]
        assert new_tag and new_tag != old_tag

    with subscriber(port, PROJECT, "0") as reconnected:
        expect_no_frame(reconnected, "an old Last-Event-ID must not replay the edit")
    with subscriber(port, PROJECT) as quiet:
        assert json.loads(patch(port, {"title": title}))["workItem"]["title"] == title
        expect_no_frame(quiet, "an unchanged edit must not wake the board")
    assert conditional(port, new_tag, 304)[1] == b""
    with subscriber(port, PROJECT) as quiet:
        patch(port, {"title": "Rolled back feed edit", "metadata": {"reject": True}}, 500, MANUAL)
        expect_no_frame(quiet, "a rolled-back edit must not wake the board")
    assert conditional(port, new_tag, 304)[1] == b""

    print("Matched feed errors, initial ping, two listeners, project scope, reconnect, no-op and rollback silence, and board ETag.")


if __name__ == "__main__":
    main(int(sys.argv[1]))
