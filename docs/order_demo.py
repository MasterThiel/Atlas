"""Run the README example against real Atlas stdio processes and temporary data."""
from collections import Counter
from contextlib import contextmanager
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile

BACKEND = Path(__file__).resolve().parents[1] / "backend"


@contextmanager
def client(folder, env, desk):
    """Each client gets its own process. Only the temporary journal is shared."""
    with subprocess.Popen(
        [sys.executable, "-B", "-u", str(BACKEND / "mcp_server.py")],
        cwd=folder, env=env, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
        text=True, encoding="utf-8",
    ) as process:
        counter = 0

        def rpc(method, **params):
            nonlocal counter
            counter += 1
            request = dict(jsonrpc="2.0", id=counter, method=method, params=params)
            process.stdin.write(json.dumps(request) + "\n")
            process.stdin.flush()
            reply = json.loads(process.stdout.readline())
            if "error" in reply:
                raise RuntimeError(reply["error"])
            return reply["result"]

        def call(tool, *, reason=None, expect_error=None, **args):
            if reason:
                args.update(desk=desk, reason=reason)
                if not env.get("CODEX_THREAD_ID"):
                    args["thread_id"] = env.get("CLAUDE_CODE_SESSION_ID") or desk
            result = rpc("tools/call", name="roadmap_" + tool,
                         arguments=dict(project="retail", **args))
            text = result["content"][0]["text"]
            if result.get("isError"):
                if expect_error and expect_error in text:
                    return text
                raise RuntimeError(text)
            if expect_error:
                raise RuntimeError("Atlas unexpectedly allowed " + tool)
            return json.loads(text)

        rpc("initialize", protocolVersion="2025-11-25", capabilities={},
            clientInfo={"name": "atlas-example", "version": "1"})
        process.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        process.stdin.flush()
        yield call


def run(folder):
    env = dict(os.environ, ATLAS_MAC_HOME=str(folder / "atlas-data"))
    subprocess.run([sys.executable, "-B", str(BACKEND / "projects.py"), "register",
                    "retail", "Retail", str(folder)], env=env, check=True,
                   stdout=subprocess.DEVNULL)
    with client(folder, env, "orders") as orders, client(folder, env, "audit") as audit:
        stage = dict(id="trial", title="Trial migration", question="Did every order move?",
                     gate="Every order ID appears exactly once.", tasks=["ORD-23", "ORD-24"])
        orders("milestones", reason="Plan a trial", milestones=[stage],
               expected_revision=orders("milestones")["revision"])
        for key, title, deps, test in [
            ("ORD-23", "Reconcile orders", [], "Compare order IDs and frequencies."),
            ("ORD-24", "Switch stores", ["ORD-23"], "Check the switch on a pilot store."),
        ]:
            task = dict(id=key, area="Orders", title=title, description=title,
                        dependencies=deps, next=test, test=test)
            task["pass"] = stage["gate"] if not deps else "Pilot store accepts an order."
            orders("create", reason="Define the acceptance test", task=task)

        first = orders("start", limit=1)["next"][0]
        print(f"Ready       {first['id']}  {first['title']}")
        revision = audit("query", task_id="ORD-23")["task"]["revision"]
        claim = orders("claim", task_id="ORD-23", expected_revision=first["revision"],
                       reason="Compare the exports")
        conflict = audit("claim", task_id="ORD-23", expected_revision=revision,
                         reason="Check orders", expect_error="Revision conflict")
        print("Claim #2   ", conflict)

        # The example performs this check. Atlas records the result.
        source = list(range(1, 12481))
        imported = source.copy()
        imported[8416] = 8416
        missing = list((Counter(source) - Counter(imported)).elements())
        extra = list((Counter(imported) - Counter(source)).elements())
        print(f"Row counts  {len(source):,} source / {len(imported):,} imported")
        finding = f"Missing {missing[0]}, duplicate {extra[0]}"
        print("ID check   ", finding)
        (folder / "diff.json").write_text(json.dumps(dict(missing=missing, extra=extra)))
        update = orders("update", task_id="ORD-23", expected_revision=claim["revision"],
                        reason="ID comparison failed", patch=dict(
                            status="blocked", blocker=finding, evidence=["diff.json"],
                            next="Fix the import and rerun the ID check."))
        orders("release", task_id="ORD-23", expected_revision=update["revision"],
               reason="Hand off the failed check")

    # No prior conversation or in-memory server state survives here.
    with client(folder, env, "next-shift") as fresh:
        task = fresh("query", task_id="ORD-23")["task"]
        print("New session", task["status"], "|", task["blocker"], "|", task["evidence"][0])
        print("Next step  ", task["next"])
        rollout = fresh("start", task_id="ORD-24")["task"]
        print("ORD-24      Waiting on", ", ".join(rollout["needs"]))
        if task["status"] != "blocked" or rollout["needs"] != ["ORD-23"]:
            raise RuntimeError("Unexpected handoff state")
        fresh("claim", task_id="ORD-24", expected_revision=rollout["revision"],
              reason="Test the prerequisite", expect_error="Unfinished dependencies")
        print("Cutover     Claim rejected by Atlas")


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="atlas-example-") as tmp:
        run(Path(tmp).resolve())
