#!/usr/bin/env python3
"""A stand-in for 'wingsuit listen' on a Unix socket, for testing the chat window.
Usage: fake_session.py SOCKET LOG. Logs every command it receives."""
import json
import os
import socket
import sys
import threading
import time

path, log = sys.argv[1], sys.argv[2]
try:
    os.unlink(path)
except FileNotFoundError:
    pass
srv = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
srv.bind(path)
srv.listen(8)


def emit(conn, obj):
    try:
        conn.sendall((json.dumps(obj) + "\n").encode())
    except OSError:
        pass


def idle(conn):
    emit(conn, {"event": "status", "state": "idle", "headline": "", "step": 0, "max_steps": 0,
                "elapsed_seconds": 0, "paused": False})


def run_sequence(conn, text):
    emit(conn, {"event": "message", "speaker": "user", "text": text, "final_line": False})
    emit(conn, {"event": "status", "state": "Thinking", "headline": "Looking at the screen",
                "step": 1, "max_steps": 40, "elapsed_seconds": 0, "paused": False})
    time.sleep(0.3)
    emit(conn, {"event": "message", "speaker": "agent",
                "text": "Opening the mail app and starting a draft to Alex.", "final_line": False})
    emit(conn, {"event": "status", "state": "Acting", "headline": "step 1: clicking Compose",
                "step": 1, "max_steps": 40, "elapsed_seconds": 2, "paused": False})
    time.sleep(0.3)
    card = {"title": "Send an email?", "body": "click Send in the mail app",
            "context": text, "why": "Sending cannot be taken back.",
            "options": ["approve", "deny", "stop"]}
    emit(conn, {"event": "status", "state": "Needs a decision", "headline": "Send an email?",
                "step": 2, "max_steps": 40, "elapsed_seconds": 3, "paused": False, "confirm": card})
    emit(conn, {"event": "message", "speaker": "agent", "text": "The draft is ready. Send it?",
                "final_line": False})


def serve(conn):
    idle(conn)
    if os.environ.get("FAKE_AUTO"):
        threading.Thread(target=run_sequence, args=(conn, "send an email to alex"), daemon=True).start()
    buf = b""
    while True:
        data = conn.recv(4096)
        if not data:
            break
        buf += data
        while b"\n" in buf:
            line, buf = buf.split(b"\n", 1)
            if not line.strip():
                continue
            with open(log, "a") as handle:
                handle.write(line.decode() + "\n")
            try:
                cmd = json.loads(line)
            except ValueError:
                continue
            kind = cmd.get("cmd")
            if kind == "status":
                idle(conn)
            elif kind in ("run", "steer"):
                run_sequence(conn, cmd["text"])
            elif kind == "confirm":
                emit(conn, {"event": "message", "speaker": "agent", "text": "Sent it.", "final_line": True, "end": "done"})
                emit(conn, {"event": "log", "message": "frames 2, tokens 1 in / 1 out", "detail": True})
                emit(conn, {"event": "done", "outcome": "done: sent the email", "steps": 2, "actions_executed": 3,
                            "actions_skipped": 0, "confirmations_asked": 1, "duration_seconds": 4.2})
                idle(conn)
            else:
                emit(conn, {"event": "log", "message": "ok: " + str(kind)})


while True:
    conn, _ = srv.accept()
    threading.Thread(target=serve, args=(conn,), daemon=True).start()
