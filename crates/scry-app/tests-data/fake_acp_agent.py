"""A fake ACP agent for Scry's tests (spec Article 14): newline-delimited JSON-RPC on stdio.

On a prompt it reads a file through the client (fs/read_text_file), streams a markdown reply in
two chunks and a plan, then asks to leave planning (an ExitPlanMode-like permission request)
and ends the turn with what was chosen. A prompt `write <path>` writes the file through the
client instead (fs/write_text_file) and ends the turn.
"""

import json
import sys


def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def read():
    line = sys.stdin.readline()
    if not line:
        sys.exit(0)
    return json.loads(line)


def request(id, method, params):
    send({"jsonrpc": "2.0", "id": id, "method": method, "params": params})
    while True:
        message = read()
        if message.get("id") == id and "method" not in message:
            return message


def update(session, body):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": session, "update": body}})


while True:
    message = read()
    method = message.get("method")
    id = message.get("id")
    params = message.get("params", {})
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": id, "result": {
            "protocolVersion": 1,
            "agentCapabilities": {"loadSession": False},
            "agentInfo": {"name": "fake", "version": "1"},
            "authMethods": [],
        }})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": id, "result": {
            "sessionId": "s1",
            "modes": {"currentModeId": "plan", "availableModes": [
                {"id": "default", "name": "Default"}, {"id": "plan", "name": "Plan"}]},
        }})
    elif method == "session/prompt":
        session = params["sessionId"]
        prompt = params["prompt"][0]["text"]
        if prompt.startswith("write "):
            request(102, "fs/write_text_file", {"sessionId": session, "path": prompt[6:], "content": "written by the agent\n"})
            update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "wrote it"}})
            send({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}})
            continue
        read_back = request(100, "fs/read_text_file", {"sessionId": session, "path": prompt})
        content = read_back.get("result", {}).get("content", "?")
        update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "# Hello\n"}})
        update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "file says: " + content}})
        update(session, {"sessionUpdate": "plan", "entries": [
            {"content": "Read the file", "priority": "high", "status": "completed"},
            {"content": "Change it", "priority": "medium", "status": "pending"}]})
        answer = request(101, "session/request_permission", {
            "sessionId": session,
            "toolCall": {"toolCallId": "exit", "title": "Ready to code?", "kind": "switch_mode",
                         "rawInput": {"plan": "# Plan\n1. Change it"}},
            "options": [
                {"optionId": "yes", "name": "Yes", "kind": "allow_once"},
                {"optionId": "no", "name": "Keep planning", "kind": "reject_once"}],
        })
        chosen = answer["result"]["outcome"].get("optionId", "cancelled")
        update(session, {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "chose " + chosen}})
        send({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}})
    elif method == "session/cancel":
        pass
    elif id is not None:
        send({"jsonrpc": "2.0", "id": id, "error": {"code": -32601, "message": "not here"}})
