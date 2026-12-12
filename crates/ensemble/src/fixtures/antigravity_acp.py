"""Sanitized Antigravity CLI 1.5.14 ACP message shapes; no real agent or network."""
import json
import os
from pathlib import Path
import sys

# ACP uses UTF-8; redirected stdin on Windows can use a legacy code page.
sys.stdin.reconfigure(encoding="utf-8")

scenario = os.environ["SCENARIO"]
fixture = Path(os.environ["FIXTURE"])
trace = fixture / "trace"
workspace = fixture / "workspace"
session = "agy-fixture-session" if scenario != "invalid-session" else "../workspace"
artifact_dir = fixture / "app-data" / "brain" / session
plan_path = artifact_dir / "implementation_plan.md"
initial = "# First proposal\r\n\r\n- Preserve these bytes.  \r\n"
metadata = {"UserFacing": True, "RequestFeedback": True, "Summary": "Plan for review"}
mode = "accept-edits" if scenario == "review" else "default"
turns = 0


def emit(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def result(request, payload):
    emit({"id": request["id"], "result": payload})


def update(update_type, **data):
    emit({"method": "session/update", "params": {
        "sessionId": session, "update": {"sessionUpdate": update_type, **data},
    }})


def agent_message(text):
    update("agent_message_chunk", content={"type": "text", "text": text})


def config_options():
    return [{"id": "mode", "name": "Mode", "category": "mode", "type": "select",
             "currentValue": mode, "options": [
                 {"value": value, "name": value}
                 for value in ["default", "accept-edits", "auto", "plan"]
             ]}]


def tool(tool_id, path, *, name="write_file", status="completed", content=None, meta=metadata,
         old="", append=None):
    raw_input = {"Path": str(path)}
    if content is not None:
        if name == "write_file":
            raw_input["Content"] = content
        else:
            raw_input.update(Target=old, Replacement=content)
    if append is not None:
        raw_input["Append"] = append
    if meta is not None:
        raw_input["ArtifactMetadata"] = meta
    return {"toolCallId": tool_id, "name": name, "title": f"Writing {path.name}",
            "kind": "edit", "status": status, "rawInput": raw_input,
            "locations": [{"path": str(path)}]}


def mutate(tool_id, path, actual, *, name="write_file", meta=metadata, status="completed",
           split=False, expected=None, append=None):
    old = path.read_bytes().decode("utf-8") if name == "edit_file" and path.exists() else ""
    call = tool(tool_id, path, name=name, meta=meta, content=actual if expected is None else expected,
                status="in_progress" if split else status, old=old, append=append)
    if split:
        update("tool_call", **call)
    if status == "completed":
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("ab" if append else "wb") as stream:
            stream.write(actual.encode("utf-8"))
    if split:
        update("tool_call_update", toolCallId=tool_id, status=status)
    else:
        update("tool_call", **call)


def permission(call, expected):
    emit({"id": 8000, "method": "session/request_permission", "params": {
        "sessionId": session, "toolCall": call, "options": [
            {"optionId": "remember", "name": "Always allow", "kind": "allow_always"},
            {"optionId": "allow", "name": "Allow once", "kind": "allow_once"},
            {"optionId": "deny", "name": "Reject once", "kind": "reject_once"},
        ],
    }})
    reply = json.loads(sys.stdin.readline())
    assert reply["id"] == 8000, reply
    assert reply["result"]["outcome"] == {"outcome": "selected", "optionId": expected}, reply


def ask_question():
    questions = [
        ("Choose a scope", ["(Recommended) Focused", "Broad"], False),
        ("Choose a primary target", ["Core", "TUI"], False),
        ("Choose additional targets", ["Core", "TUI"], True),
        ("Choose a report format", ["Summary", "Full report"], False),
    ]
    properties = {}
    for index, (title, labels, multi) in enumerate(questions, 1):
        name = f"q{index}"
        options = [{"const": str(i), "title": label} for i, label in enumerate(labels, 1)]
        select = {"type": "array", "items": {"anyOf": options}} if multi else {
            "type": "string", "oneOf": options,
        }
        properties[name] = {"title": title, **select}
        properties[f"{name}_other"] = {
            "type": "string", "title": "Other",
            "description": f"Optional free-form answer to: {title}",
        }
    emit({"id": 8001, "method": "elicitation/create", "params": {
        "mode": "form", "sessionId": session, "message": "Antigravity needs your input to continue.",
        "requestedSchema": {"type": "object", "properties": properties},
    }})
    reply = json.loads(sys.stdin.readline())
    assert reply["id"] == 8001, reply
    assert reply["result"]["action"] == "accept", reply
    assert reply["result"]["content"] == {
        "q1": "1",
        "q2": "1", "q2_other": "  Only for the first release\r\n— café  ",
        "q3": ["2"], "q3_other": "Custom target",
    }, reply
    mark("ask-question-accepted")


def mark(entry):
    with trace.open("a", encoding="utf-8", newline="\n") as stream:
        stream.write(entry + "\n")


for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    params = message.get("params", {})
    if method == "initialize":
        resume = {} if scenario != "load-replay" else None
        result(message, {"protocolVersion": 1, "agentInfo": {"name": "agy", "version": "1.5.14"},
                         "agentCapabilities": {"loadSession": True,
                                               "promptCapabilities": {"image": True},
                                               "sessionCapabilities": {"resume": resume}},
                         "_meta": {"antigravity": {"systemPrompt": {"append": True}}}})
    elif method in ("session/new", "session/resume", "session/load"):
        mark(method)
        if scenario == "review":
            assert "systemPrompt" not in params["_meta"], params
            append = params["_meta"]["antigravity"]["systemPrompt"]["append"]
            assert "source-read-only review" in append and "precise locations" in append
        else:
            assert "_meta" not in params, params
        if method != "session/new":
            assert params["sessionId"] == session, params
        if method == "session/load":
            # agy session/load replays already-completed tools before returning.
            update("tool_call", **tool("historical-write", plan_path, content=initial))
        result(message, {"sessionId": session, "configOptions": config_options()})
    elif method == "session/set_config_option":
        assert params["configId"] == "mode", params
        mode = params["value"]
        result(message, {"configOptions": config_options()})
    elif method == "session/prompt":
        turns += 1
        text = params["prompt"][0]["text"]
        assert mode == ("default" if scenario == "review" else "plan"), mode
        if scenario == "review":
            assert "source-read-only review" in text
            permission(tool("review-workspace-edit", workspace / "source.md", meta=None), "deny")
            agent_message("[P1] source.md:1 — Invalid input reaches the parser unchecked.")
        elif scenario == "ask-question":
            ask_question()
            mutate("after-question", plan_path, initial)
        elif scenario == "ambiguous":
            mutate("first", plan_path, initial)
            mutate("second", artifact_dir / "different.md", "# Competing plan\n")
        elif scenario in ("latest-failed", "nonterminal"):
            mutate("first", plan_path, initial)
            update("tool_call", **tool("latest", plan_path, name="edit_file", meta=None,
                                       status="failed" if scenario == "latest-failed" else "in_progress"))
        elif scenario == "mismatched-path":
            call = tool("conflict", plan_path, content=initial)
            call["locations"] = [{"path": str(artifact_dir / "other.md")}]
            update("tool_call", **call)
        elif scenario == "mismatched-diff":
            call = tool("conflict", plan_path, content=initial)
            call["content"] = [{"type": "diff", "path": str(workspace / "source.md"),
                                "oldText": "old", "newText": "new"}]
            update("tool_call", **call)
        elif scenario in ("windows-mixed-completion", "windows-conflicting-location",
                          "windows-foreign-diff", "windows-workspace-diff"):
            # agy keeps rawInput unchanged on completion but reports locations
            # and diffs with a leading slash before the drive letter.
            call = tool("mixed-write", plan_path, status="in_progress", content=initial)
            call["rawInput"]["Overwrite"] = True
            update("tool_call", **call)
            artifact_dir.mkdir(parents=True, exist_ok=True)
            plan_path.write_bytes(initial.encode("utf-8"))
            reported = "/" + plan_path.as_posix()
            locations = [{"path": reported}]
            diffs = [{"type": "diff", "path": reported, "newText": initial}]
            if scenario == "windows-conflicting-location":
                other = artifact_dir / "other.md"
                other.write_bytes(initial.encode("utf-8"))
                locations.append({"path": "/" + other.as_posix()})
            elif scenario in ("windows-foreign-diff", "windows-workspace-diff"):
                outside = (artifact_dir.with_name("other-session") / plan_path.name
                           if scenario == "windows-foreign-diff" else workspace / "source.md")
                diffs.append({"type": "diff", "path": "/" + outside.as_posix(), "newText": initial})
            update("tool_call_update", **{**call, "status": "completed", "locations": locations, "content": diffs})
        elif scenario == "workspace-observed":
            # Real agy announces the workspace write before updating it to
            # pending and requesting permission. The announcement fails closed.
            update("tool_call", **tool("bypassed", workspace / "source.md", content=initial,
                                       status="in_progress"))
            update("tool_call_update", toolCallId="bypassed", status="pending")
        elif scenario == "workspace-denied":
            # Exercise the permission fallback in isolation, without a prior
            # tool announcement that already cancels a real agy Plan attempt.
            permission(tool("edit-source", workspace / "source.md", meta=None), "deny")
            agent_message("No mutation was approved.")
        elif scenario == "artifact-granted":
            permission(tool("granted", plan_path, status="pending", content=initial), "allow")
            mutate("granted", plan_path, initial, split=True)
        elif scenario in ("windows-artifact-granted", "windows-workspace-denied"):
            granted = scenario == "windows-artifact-granted"
            target = plan_path if granted else workspace / "source.md"
            call = tool("granted", target, status="pending", content=initial)
            posix = target.as_posix()
            # The permission report has only rawInput.Path. If granted, the
            # mutation that follows uses the native path and original drive case.
            call["rawInput"]["Path"] = "/" + posix[0].swapcase() + posix[1:]
            call["locations"] = []
            permission(call, "allow" if granted else "deny")
            if granted:
                mutate("granted", plan_path, initial, split=True)
        elif scenario == "denied-malformed-input":
            mutate("valid", plan_path, initial)
            malformed = tool("invalid", plan_path, content=17, status="pending")
            permission(malformed, "deny")
        elif scenario == "denied-conflicting-input":
            update("tool_call", **tool("valid", plan_path, content=initial, status="in_progress"))
            conflict = tool("valid", plan_path, content=initial, status="pending", append=True)
            permission(conflict, "deny")
            artifact_dir.mkdir(parents=True, exist_ok=True)
            plan_path.write_bytes(initial.encode("utf-8"))
            update("tool_call_update", toolCallId="valid", status="completed", rawInput={"Append": False})
        elif scenario == "append":
            artifact_dir.mkdir(parents=True, exist_ok=True)
            plan_path.write_bytes(initial.encode("utf-8"))
            mutate("append", plan_path, "\n- Appended verification.\n", append=True, split=True)
        elif scenario.startswith("conflicting-"):
            update("tool_call", **tool("write", plan_path, content=initial, status="in_progress", append=False))
            changed = {
                "conflicting-append": {"Append": True},
                "conflicting-content": {"Content": "# Unexpected replacement\n"},
                "conflicting-metadata": {"ArtifactMetadata": {"RequestFeedback": False}},
            }[scenario]
            update("tool_call_update", toolCallId="write", status="completed", rawInput=changed)
        elif scenario == "failed-plan-not-known":
            update("tool_call", **tool("failed-plan", plan_path, content=initial, status="failed"))
            mutate("nonplan-edit", plan_path, "# Notes, not a plan\n", name="edit_file", meta=None)
        elif scenario == "early-stop-unresolved":
            if turns == 1:
                update("tool_call", **tool("stalled-write", plan_path, status="in_progress", content=initial))
                result(message, {"stopReason": "max_tokens"})
                continue
            agent_message("An unresolved write must not receive a repair turn.")
        elif scenario == "oversized":
            mutate("too-large", plan_path, "# Plan\n" + "x" * (128 * 1024))
        elif scenario == "content-mismatch":
            mutate("mismatch", plan_path, "# Changed on disk\n", expected=initial)
        elif scenario in ("symlink", "hardlink"):
            artifact_dir.mkdir(parents=True)
            target = fixture / "linked-file.md"
            target.write_bytes(initial.encode("utf-8"))
            if scenario == "symlink":
                plan_path.symlink_to(target)
            else:
                os.link(target, plan_path)
            update("tool_call", **tool("linked", plan_path, content=initial))
        elif scenario == "repair":
            if turns == 1:
                result(message, {"stopReason": "max_tokens"})
                continue
            assert "single direct artifact" in text and "RequestFeedback: true" in text, text
            mutate("repaired", plan_path, initial)
        elif scenario in ("multi", "load-replay", "resume", "retired-redirect", "resume-interrupted-latest"):
            if "Discuss only" in text:
                if scenario == "multi":
                    update("tool_call_update", toolCallId="initial", kind="edit", status="completed",
                           content=[{"type": "diff", "path": str(plan_path), "oldText": None, "newText": initial}])
                if scenario == "retired-redirect":
                    # No name or kind: only the old verified identity makes
                    # this delta subject to mutation path checks.
                    update("tool_call_update", toolCallId="initial",
                           locations=[{"path": str(workspace / "source.md")}])
                agent_message("Discussion without artifact publication.")
            elif "Revise with metadata" in text:
                mutate("edit-metadata", plan_path, "# Revised with metadata\n", name="edit_file")
            elif "Revise without metadata" in text:
                mutate("edit-no-metadata", plan_path, "# Revised without metadata\n", name="edit_file", meta=None, split=True)
            elif "Crash before completing" in text:
                # Only the initial report is trustworthy. A retry of the same
                # generation must not adopt a terminal for this old ID.
                update("tool_call", **tool("crashed-edit", plan_path, name="edit_file", status="in_progress", meta=None))
                os._exit(17)
            elif text == "continue":
                update("tool_call_update", toolCallId="crashed-edit", status="completed")
                if scenario != "resume-interrupted-latest":
                    mutate("resumed-edit", plan_path, "# Recovered edit\n", name="edit_file", meta=None)
            else:
                assert "ask_question" in text and "ArtifactMetadata" in text and "ExitPlanMode" not in text, text
                if scenario == "multi":
                    mutate("task", artifact_dir / "task.md", "# Task list\n",
                           meta={"UserFacing": True, "RequestFeedback": False})
                    mutate("private", artifact_dir / "private.md", "# Not for user review\n",
                           meta={"UserFacing": False, "RequestFeedback": True})
                    mutate("scratch", artifact_dir / "scratch" / "nested" / "notes.txt", "notes")
                mutate("initial", plan_path, initial, split=True)
                if scenario == "resume-interrupted-latest":
                    update("tool_call", **tool("crashed-edit", plan_path, name="edit_file", status="in_progress", meta=None))
                    os._exit(17)
        else:
            assert scenario in ("single", "two-step"), scenario
            mutate("write-1", plan_path, initial, split=scenario == "two-step")
        result(message, {"stopReason": "end_turn"})
    elif method == "session/cancel":
        pass
    else:
        raise AssertionError(message)
