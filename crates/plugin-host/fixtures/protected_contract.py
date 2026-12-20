"""316 contract examples, before wire selection. No network, DB or host implementation.

The fake vault and transport are test doubles. These cases define the expected
effects of a single invocation; production integration must repeat the assertions.
"""
import json
import unittest
from dataclasses import dataclass, replace


SOURCE = "synthetic-payload-canary"
ISSUED = "synthetic-issued-canary"
AUTH = "synthetic-auth-canary"


@dataclass(frozen=True)
class Approval:
    tenant: str
    digest: str
    kind: str
    action: str
    method: str
    target: str
    auth: str
    source: str | None = None
    destination: str | None = None


UPDATE = Approval("one", "digest1", "protected.secret", "update", "PUT",
                  "https://git.example/sub/api/v1/repos/team/tools/actions/secrets/CI_KEY",
                  "service", "payload")
REGISTER = Approval("one", "digest1", "protected.runner", "register", "POST",
                    "https://git.example/sub/api/v1/repos/team/tools/actions/runners",
                    "service", destination="runner-token")
EXCHANGE = Approval("one", "digest1", "protected.exchange", "exchange", "POST",
                    "https://fixture.example/exchange", "service", "payload", "issued-token")


def unique(pairs):
    if len(dict(pairs)) != len(pairs):
        raise ValueError
    return dict(pairs)


class Fixture:
    def __init__(self, approval):
        self.approved = approval
        self.grants = {"authenticate", "input", "capture"}
        self.sends = []
        self.slot = "empty"
        self.saved = None

    def invoke(self, request, public, reply, *, count=1, claim=True, commit=True):
        if request != self.approved or not claim or "authenticate" not in self.grants:
            return "denied"
        if request.source and "input" not in self.grants:
            return "denied"
        if request.destination and ("capture" not in self.grants or self.slot != "empty" or count != 1):
            return "denied"
        if public != ({"name": "build"} if request == REGISTER else {}):
            return "denied"
        if request.destination:
            self.slot = "reserved"
        body = dict(public)
        if request.source:
            body["data"] = SOURCE
        self.sends.append((request.method, request.target, AUTH, body))
        if request.destination:
            # A crash from this boundary onward must never reopen the slot.
            self.slot = "uncertain"
        if reply is None:
            return "uncertain"
        status, headers, raw = reply
        if not request.destination:
            if status in (201, 204) and not raw:
                return {"status": status, "target": "CI_KEY"}
            return "uncertain"
        if status != 201 or any(k.lower() == "token" for k in headers):
            return "uncertain"
        try:
            data = json.loads(raw, object_pairs_hook=unique)
        except ValueError:
            return "uncertain"
        if (not isinstance(data, dict) or type(data.get("id")) is not int or data["id"] <= 0
                or not isinstance(data.get("token"), str) or not data["token"] or not commit):
            return "uncertain"
        self.saved = data["token"]
        self.slot = "filled"
        return {"id": data["id"], "captured": True}


class Contract(unittest.TestCase):
    def test_receipts(self):
        reply = (201, {"other": AUTH}, json.dumps({"id": 42, "token": ISSUED, "echo": SOURCE}))
        for rule in (UPDATE, REGISTER, EXCHANGE):
            fixture = Fixture(rule)
            receipt = fixture.invoke(rule, {"name": "build"} if rule == REGISTER else {},
                                     reply if rule.destination else (204, {}, ""))
            self.assertEqual(len(fixture.sends), 1)
            self.assertEqual(fixture.sends[0][3].get("data"), SOURCE if rule.source else None)
            self.assertEqual(fixture.saved, ISSUED if rule.destination else None)
            self.assertEqual(receipt, {"id": 42, "captured": True} if rule.destination else
                             {"status": 204, "target": "CI_KEY"})
            for value in (AUTH, SOURCE, ISSUED):
                self.assertNotIn(value, json.dumps(receipt))

    def test_preflight(self):
        fixture = Fixture(EXCHANGE)
        for field in EXCHANGE.__dataclass_fields__:
            self.assertEqual(fixture.invoke(replace(EXCHANGE, **{field: "other"}), {}, None), "denied")
        for payload in ({"data": SOURCE}, {"data": "{{ $json.secret }}"}, {"raw": True},
                        {"headers": {}}, {"url": UPDATE.target}):
            self.assertEqual(fixture.invoke(EXCHANGE, payload, None), "denied")
        for grant in sorted(fixture.grants):
            fixture.grants.remove(grant)
            self.assertEqual(fixture.invoke(EXCHANGE, {}, None), "denied")
            fixture.grants.add(grant)
        for options in ({"count": 2}, {"claim": False}):
            self.assertEqual(fixture.invoke(EXCHANGE, {}, None, **options), "denied")
        self.assertEqual(fixture.slot, "empty")
        self.assertEqual(fixture.sends, [])

    def test_no_replay_after_dispatch(self):
        valid = json.dumps({"id": 1, "token": ISSUED})
        for reply in (None, (302, {}, valid), (500, {}, SOURCE), (201, {}, "{}"),
                      (201, {}, '{"id":1,"token":"a","token":"b"}'),
                      (201, {"Token": ISSUED}, valid), (201, {}, valid)):
            fixture = Fixture(EXCHANGE)
            result = fixture.invoke(EXCHANGE, {}, reply, commit=reply != (201, {}, valid))
            self.assertEqual(result, "uncertain")
            self.assertIsNone(fixture.saved)
            self.assertEqual(fixture.slot, "uncertain")
            self.assertEqual(fixture.invoke(EXCHANGE, {}, reply), "denied")
            self.assertEqual(len(fixture.sends), 1)


if __name__ == "__main__":
    unittest.main()
