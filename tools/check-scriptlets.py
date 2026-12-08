"""Headless-Chrome behavioural check of a generated Shields site script.

Usage: python -I tools/check-scriptlets.py <script.js> [chrome.exe]

<script.js> is the injected script for a YouTube watch page (see
crates/shields/examples/youtube_script.rs). It is wrapped exactly like
crates/engine/src/docscript.rs `wrap` and served from localhost, then loaded
before the page's own scripts, as the document-start registration does.

Checks (all must hold):
  1. the player response the page assigns afterwards has its ad data removed;
  2. non-ad data in that response survives;
  3. an iframe on the same host is left alone (main frame only);
  4. a registration for another host does nothing.
"""

import http.server
import json
import subprocess
import sys
import tempfile
import threading

script = open(sys.argv[1], encoding="utf-8").read()
chrome = sys.argv[2] if len(sys.argv) > 2 else r"C:\Program Files\Google\Chrome\Application\chrome.exe"


def wrap(host, body):
    return (
        "(() => { try { if (window !== window.top || location.hostname !== "
        + json.dumps(host)
        + ") return;\n"
        + body
        + "\n} catch (e) {} })();"
    )


PLAYER = (
    "window.ytInitialPlayerResponse = {adPlacements:[{a:1}], playerAds:[{b:2}],"
    " adSlots:[{c:3}], videoDetails:{title:'kept'}};"
    "window.__result = {ads: JSON.stringify([ytInitialPlayerResponse.adPlacements,"
    " ytInitialPlayerResponse.playerAds, ytInitialPlayerResponse.adSlots]),"
    " title: ytInitialPlayerResponse.videoDetails.title};"
)


def page(host, with_iframe):
    frame = '<iframe src="/frame.html"></iframe>' if with_iframe else ""
    return (
        "<!doctype html><html><head><script>"
        + wrap(host, script)
        + "</script></head><body>"
        + frame
        + "<script>"
        + PLAYER
        + "</script><script>"
        "setTimeout(() => { document.title = JSON.stringify({main: window.__result,"
        " frame: (document.querySelector('iframe') || {}).contentWindow"
        " && frame_result()}); }, 300);"
        "function frame_result() { try { return document.querySelector('iframe')"
        ".contentWindow.__result; } catch (e) { return 'blocked'; } }"
        "</script></body></html>"
    )


def frame_page():
    # The wrapper script is not registered for this frame's document by the
    # browser here; emulate the registration (it runs in every frame) by
    # including it. It must refuse because window !== window.top.
    return (
        "<!doctype html><script>"
        + wrap("localhost", script)
        + "</script><script>"
        + PLAYER
        + "</script>"
    )


routes = {}


class Handler(http.server.BaseHTTPRequestHandler):
    def do_GET(self):
        body = routes.get(self.path.split("?")[0])
        if body is None:
            self.send_response(404)
            self.end_headers()
            return
        self.send_response(200)
        self.send_header("Content-Type", "text/html; charset=utf-8")
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *args):
        pass


server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
port = server.server_address[1]
threading.Thread(target=server.serve_forever, daemon=True).start()
routes["/match.html"] = page("localhost", True)
routes["/mismatch.html"] = page("youtube.com", False)
routes["/frame.html"] = frame_page()


def title_of(path):
    out = subprocess.run(
        [
            chrome,
            "--headless=new",
            "--disable-gpu",
            "--no-sandbox",
            "--user-data-dir=" + profile.name,
            "--virtual-time-budget=3000",
            "--dump-dom",
            f"http://localhost:{port}{path}",
        ],
        capture_output=True,
        text=True,
        timeout=60,
    ).stdout
    start = out.index("<title>") + 7
    end = out.index("</title>")
    text = out[start:end].replace("&quot;", '"').replace("&amp;", "&")
    return json.loads(text)


profile = tempfile.TemporaryDirectory(ignore_cleanup_errors=True)
failures = []


def check(name, ok, detail):
    print(("PASS " if ok else "FAIL ") + name + "  " + detail)
    if not ok:
        failures.append(name)


matched = title_of("/match.html")
main = matched["main"]
check("1 ad data removed in main frame", main["ads"] == "[null,null,null]", main["ads"])
check("2 other player data kept", main["title"] == "kept", main["title"])
frame = matched["frame"]
check(
    "3 same-host iframe untouched",
    isinstance(frame, dict) and frame["ads"] != "[null,null,null]",
    json.dumps(frame),
)
other = title_of("/mismatch.html")["main"]
check("4 other-host registration inert", other["ads"] != "[null,null,null]", other["ads"])

sys.exit(1 if failures else 0)
