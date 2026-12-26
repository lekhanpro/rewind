"""An MCP server that wants a login, and its login service, in one. Prints its port. GET /expire ends the access token
that is good now, as time would."""
import base64, hashlib, json, sys
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from urllib.parse import parse_qs, urlparse

state = {"access": None, "refresh": None, "count": 0, "challenge": None, "renewed": 0, "secret": None}


class Handler(BaseHTTPRequestHandler):
    def log_message(self, *_):
        pass

    def base(self):
        return f"http://127.0.0.1:{self.server.server_port}"

    def say(self, status, body=None, **headers):
        data = b"" if body is None else json.dumps(body).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        for name, value in headers.items():
            self.send_header(name.replace("_", "-"), value)
        self.end_headers()
        self.wfile.write(data)

    def do_GET(self):
        url, base = urlparse(self.path), self.base()
        if url.path == "/about":
            self.say(200, {"resource": f"{base}/mcp", "authorization_servers": [base]})
        elif url.path.startswith("/.well-known/oauth-authorization-server"):
            # With "closed" it lets no program register itself.
            closed = {} if "closed" in sys.argv else {"registration_endpoint": f"{base}/register"}
            self.say(200, {
                **closed,
                "issuer": base, "authorization_endpoint": f"{base}/authorize", "token_endpoint": f"{base}/token",
                "code_challenge_methods_supported": ["S256"],
                "token_endpoint_auth_methods_supported": ["none"]})
        elif url.path == "/authorize":
            asked = {k: v[0] for k, v in parse_qs(url.query).items()}
            state["challenge"] = asked["code_challenge"]
            self.say(302, location=f"{asked['redirect_uri']}?code=c0de&state={asked['state']}")
        elif url.path == "/expire":
            state["access"] = "gone"
            self.say(200, {})
        elif url.path == "/secret":
            self.say(200, state["secret"])
        elif url.path == "/renewed":
            self.say(200, state["renewed"])
        else:
            self.say(404)

    def do_POST(self):
        body = self.rfile.read(int(self.headers.get("content-length", 0))).decode()
        if self.path == "/register":
            return self.say(201, {"client_id": "me", "token_endpoint_auth_method": "none"})
        if self.path == "/token":
            asked = {k: v[0] for k, v in parse_qs(body).items()}
            state["secret"] = asked.get("client_secret")
            if asked["grant_type"] == "authorization_code":
                digest = hashlib.sha256(asked["code_verifier"].encode()).digest()
                good = base64.urlsafe_b64encode(digest).decode().rstrip("=") == state["challenge"]
            else:
                good = asked["refresh_token"] == state["refresh"]
                state["renewed"] += good
            if not good:
                return self.say(400, {"error": "invalid_grant"})
            state["count"] += 1
            state["access"], state["refresh"] = f"access{state['count']}", f"refresh{state['count']}"
            return self.say(200, {"access_token": state["access"], "refresh_token": state["refresh"], "token_type": "Bearer"})
        if state["access"] is None or self.headers.get("authorization") != f"Bearer {state['access']}":
            return self.say(401, www_authenticate=f'Bearer resource_metadata="{self.base()}/about"')
        m = json.loads(body)
        if "id" not in m:
            return self.say(202)
        results = {
            "initialize": {"protocolVersion": "2025-06-18", "capabilities": {"tools": {}},
                           "serverInfo": {"name": "guarded", "version": "1"}},
            "tools/list": {"tools": [{"name": "open", "inputSchema": {"type": "object"}}]},
            "tools/call": {"content": [{"type": "text", "text": "the vault is open"}]},
        }
        if m["method"] in results:
            return self.say(200, {"jsonrpc": "2.0", "id": m["id"], "result": results[m["method"]]})
        self.say(400, {"jsonrpc": "2.0", "id": m["id"], "error": {"code": -32601, "message": "no"}})


server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
print(server.server_port, flush=True)
sys.stdout.close()
server.serve_forever()
