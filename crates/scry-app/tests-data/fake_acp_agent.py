"""A fake ACP agent for Scry's tests (spec Article 14): newline-delimited JSON-RPC on stdio.

On a prompt it reads a file through the client (fs/read_text_file), streams a markdown reply in
two chunks and a plan, then asks to leave planning (an ExitPlanMode-like permission request)
and ends the turn with what was chosen. A prompt `write <path>` writes the file through the
client instead (fs/write_text_file) and ends the turn. `run <limit> <command>` runs the command
in a client terminal (terminal/*, with GREETING=hi), shows it in a tool call, waits for it, and
replies with its exit code and output (at most `limit` bytes). `pid` replies with its process id, and
`exit` exits. Each session it makes has its own id and each prompt runs on its own thread, so
threads can share it as they share a real agent.
"""

import itertools
import json
import os
import queue
import sys
import threading

lock = threading.Lock()
# Our requests waiting for their answer, by id.
answers = {}
request_ids = itertools.count(100)


def send(message):
    with lock:
        sys.stdout.write(json.dumps(message) + "\n")
        sys.stdout.flush()


def request(method, params):
    answer = queue.Queue()
    with lock:
        id = next(request_ids)
        answers[id] = answer
    send({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    return answer.get()


def update(session, body):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": body}})


def say(session, text):
    update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}})


def turn(id, params):
    session = params["sessionId"]
    prompt = params["prompt"][0]["text"]
    if prompt == "exit":
        os._exit(0)
    if prompt == "pid":
        say(session, "pid %d" % os.getpid())
    elif prompt.startswith("run "):
        _, limit, command = prompt.split(" ", 2)
        created = request("terminal/create", {"sessionId": session, "command": "/bin/sh", "args": ["-c", command],
                                               "env": [{"name": "GREETING", "value": "hi"}], "outputByteLimit": int(limit)})
        terminal = created["result"]["terminalId"]
        update(session, {"sessionUpdate": "tool_call", "toolCallId": "run-" + terminal, "title": command, "kind": "execute",
                         "status": "in_progress", "content": [{"type": "terminal", "terminalId": terminal}]})
        exited = request("terminal/wait_for_exit", {"sessionId": session, "terminalId": terminal})["result"]
        output = request("terminal/output", {"sessionId": session, "terminalId": terminal})["result"]
        request("terminal/release", {"sessionId": session, "terminalId": terminal})
        update(session, {"sessionUpdate": "tool_call_update", "toolCallId": "run-" + terminal, "status": "completed"})
        say(session, "terminal %s exit %s%s: %s" % (terminal, exited.get("exitCode"), " truncated" if output["truncated"] else "", output["output"]))
    elif prompt.startswith("write "):
        request("fs/write_text_file", {"sessionId": session, "path": prompt[6:], "content": "written by the agent\n"})
        say(session, "wrote it")
    else:
        read_back = request("fs/read_text_file", {"sessionId": session, "path": prompt})
        content = read_back.get("result", {}).get("content", "?")
        say(session, "# Hello\n")
        say(session, "file says: " + content)
        update(session, {"sessionUpdate": "plan", "entries": [
            {"content": "Read the file", "priority": "high", "status": "completed"},
            {"content": "Change it", "priority": "medium", "status": "pending"}]})
        answer = request("session/request_permission", {
            "sessionId": session,
            "toolCall": {"toolCallId": "exit", "title": "Ready to code?", "kind": "switch_mode",
                         "rawInput": {"plan": "# Plan\n1. Change it"}},
            "options": [
                {"optionId": "yes", "name": "Yes", "kind": "allow_once"},
                {"optionId": "no", "name": "Keep planning", "kind": "reject_once"}],
        })
        chosen = answer.get("result", {}).get("outcome", {}).get("optionId", "cancelled")
        say(session, "chose " + chosen)
    send({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}})


sessions = 0
for line in sys.stdin:
    message = json.loads(line)
    method = message.get("method")
    id = message.get("id")
    params = message.get("params", {})
    if method is None:
        with lock:
            answer = answers.pop(id, None)
        if answer:
            answer.put(message)
    elif method == "initialize":
        send({"jsonrpc": "2.0", "id": id, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": False},
            "agentInfo": {"name": "fake", "version": "1"},
            "authMethods": [],
        }})
    elif method == "session/new":
        sessions += 1
        send({"jsonrpc": "2.0", "id": id, "result": {
            "sessionId": "s%d" % sessions,
            "modes": {"currentModeId": "plan", "availableModes": [
                {"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"}]},
        }})
    elif method == "session/prompt":
        threading.Thread(target=turn, args=(id, params), daemon=True).start()
    elif id is not None:
        send({"jsonrpc": "2.0", "id": id, "result": {}})
