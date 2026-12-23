import json
import time
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

PORT = 18081
GB = 1000**3
USED_GB = {"/profile": 20, "/plenty": 20, "/low": 95, "/used-up": 100, "/plain": None}
NODES = [f"{place} {number:02}" for place in ("香港", "日本", "新加坡", "美国") for number in (1, 2)]


class Subscriptions(BaseHTTPRequestHandler):
    failing = False

    def do_GET(self):
        if self.path in ("/fail", "/recover"):
            Subscriptions.failing = self.path == "/fail"
            return self.reply(200, {"failing": self.failing})
        if self.path not in USED_GB:
            return self.reply(404, {"error": "not found"})
        if self.failing:
            return self.reply(503, {"error": "unavailable"})
        outbounds = [{"type": "socks", "tag": node, "server": "127.0.0.1", "server_port": 9} for node in NODES]
        if self.path == "/profile":
            outbounds.insert(0, {"type": "selector", "tag": "节点选择", "outbounds": NODES})
        self.reply(200, {"outbounds": outbounds}, USED_GB[self.path])

    def reply(self, status, body, used_gb=None):
        data = json.dumps(body, ensure_ascii=False).encode()
        self.send_response(status)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(data)))
        if used_gb is not None:
            expire = int(time.time()) + 30 * 86400
            self.send_header("Subscription-Userinfo", f"upload=0; download={used_gb * GB}; total={100 * GB}; expire={expire}")
        self.end_headers()
        self.wfile.write(data)


ThreadingHTTPServer(("127.0.0.1", PORT), Subscriptions).serve_forever()
