"""A stand-in for the AI planner (OpenAI-compatible, streaming) for live tests: no API calls, no cost.

Each request gets the next reply from a script (one JSON line per program line), after an optional delay.
usage: python fakeai.py PORT SCRIPT.json      SCRIPT = [{"delay": 6, "lines": ["{\"done\":{}}"]}, ...]
Requests are logged to SCRIPT.log (the time each arrived)."""
import json, sys, time, http.server, threading

PORT, SCRIPT = int(sys.argv[1]), sys.argv[2]
replies = json.load(open(SCRIPT, encoding="utf-8"))
n = [0]
lock = threading.Lock()

class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a):
        pass

    def do_GET(self):  # /models (keep-warm)
        self.send_response(200); self.send_header("content-type", "application/json"); self.end_headers()
        self.wfile.write(b'{"data":[]}')

    def do_POST(self):
        self.rfile.read(int(self.headers.get("content-length", 0)))
        with lock:
            k = n[0]; n[0] += 1
        r = replies[min(k, len(replies) - 1)]
        with open(SCRIPT + ".log", "a") as f:
            f.write(f"{time.time():.3f} request {k}\n")
        self.send_response(200); self.send_header("content-type", "text/event-stream"); self.end_headers()
        try:
            time.sleep(r.get("delay", 0))
            for l in r["lines"]:
                ch = {"choices": [{"delta": {"content": l + "\n"}}]}
                self.wfile.write(f"data: {json.dumps(ch)}\n\n".encode()); self.wfile.flush()
                time.sleep(r.get("gap", 0.02))
            self.wfile.write(b'data: {"choices":[],"usage":{"prompt_tokens":10,"completion_tokens":5}}\n\ndata: [DONE]\n\n')
        except OSError:
            pass

http.server.ThreadingHTTPServer(("127.0.0.1", PORT), H).serve_forever()
