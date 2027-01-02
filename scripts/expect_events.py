#!/usr/bin/env python3
"""Waits until the indexer's API has every expected transfer, then checks what it serves, page by page.

    python3 expect_events.py <api url> <contract name> <amount>...

Each amount must be there exactly once: a missing one was lost, a second one was stored twice. The pages must be full
but for the last, in order, without a repeat, and a last page that is exactly full must not promise another.
"""
import json
import sys
import time
import urllib.request

PAGE = 4
WAIT_SECONDS = 180


def get(url):
    with urllib.request.urlopen(url, timeout=30) as answer:
        return json.load(answer)


def pages(api, contract, limit):
    after = ""
    while True:
        page = get(f"{api}/events?contract={contract}&limit={limit}{after}")
        yield page
        if page["next"] is None:
            return
        after = f"&after={page['next']}"


def amounts(events):
    # A transfer's data is its amount.
    return [e["data"] for e in events if e["topics"] and e["topics"][0] == "transfer"]


def check(api, contract, expected):
    deadline = time.monotonic() + WAIT_SECONDS
    while True:
        got = [e for page in pages(api, contract, 1000) for e in page["events"]]
        absent = [a for a in expected if a not in amounts(got)]
        if not absent:
            break
        if time.monotonic() > deadline:
            sys.exit(f"FAIL: after {WAIT_SECONDS} s still without the transfers of {', '.join(absent)}")
        time.sleep(2)

    paged = list(pages(api, contract, PAGE))
    events = [e for page in paged for e in page["events"]]
    ids = [e["id"] for e in events]
    if ids != sorted(set(ids)):
        sys.exit(f"FAIL: the pages repeat or reorder events: {ids}")
    if any(len(page["events"]) != PAGE for page in paged[:-1]):
        sys.exit(f"FAIL: a page before the last is not full: {[len(page['events']) for page in paged]}")
    # The network pays out transfers and fees of its own, so only the expected amounts are counted.
    wrong = {a: amounts(events).count(a) for a in expected if amounts(events).count(a) != 1}
    if wrong:
        sys.exit(f"FAIL: want each of these once, and got it this many times: {wrong}")
    full = get(f"{api}/events?contract={contract}&limit={len(events)}")
    if len(full["events"]) != len(events) or full["next"] is not None:
        sys.exit(f"FAIL: a full last page: {len(full['events'])} of {len(events)} events, next {full['next']}")
    print(f"   {len(expected)} transfers made here, each once; {len(events)} events in {len(paged)} pages")


if __name__ == "__main__":
    check(sys.argv[1], sys.argv[2], sys.argv[3:])
