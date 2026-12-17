#!/usr/bin/env python3
"""A standalone launch walked through in a real browser: what only a browser
enforces of the authorization server's pages (design/smart-authorization.md,
sections 5.3 and 10).

  ci/authorization_walk.py SERVER_BINARY firefox|chrome [DRIVER]

DRIVER is geckodriver or chromedriver (found on the PATH without it). The
script starts a server of its own (a data directory and settings in a
temporary directory, passwords of its own making), a page standing for the
app, and the browser, headless, driven by W3C WebDriver. `ci/inferno_launch.py`
plays the user by plain HTTP; what that can't show is checked here:

  - the pages' stylesheet is applied under their CSP, and no script is on them;
  - the session's cookie is HttpOnly and SameSite=Lax, and changes at login;
  - a wrong password comes back to the login page with a message;
  - markup in a patient's name is shown as text;
  - Allow takes the browser to the app's redirect_uri (the CSP's form-action
    lets the redirect after the post through), the state as it was sent;
  - the code is exchanged, and the token reads the patient picked and no other;
  - Back doesn't decide the same request twice;
  - the user's page of grants lists the one given, ends it by its button
    (its refresh token is refused after), and signs out;
  - the launch page (an EHR launch): signed in there, a patient, the app and
    an encounter picked, the browser is taken to the app's launch address
    with `iss` and `launch` (a redirect after a post, to another origin
    again); the app's request that names the launch shows consent with that
    patient picked, and the token says the patient and the encounter;
  - the pages are not shown in a frame of another site (two headers say so,
    frame-ancestors and X-Frame-Options, and either alone stops it: the walk
    shows the frame refused, a test of the headers shows each is sent).

Exit 1 when a check fails; every check is printed either way.
"""
import hashlib
import http.server
import json
import os
import secrets
import shutil
import socket
import subprocess
import sys
import tempfile
import threading
import time
import urllib.error
import urllib.parse
import urllib.request

VERIFIER = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"
CHALLENGE = "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"  # RFC 7636, appendix B
STATE = "st/ate 1&x"
ELEMENT = "element-6066-11e4-a52e-4f735466cecf"


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def http_json(method, url, body=None, headers=None):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(url, data=data, method=method, headers={"Content-Type": "application/json", **(headers or {})})
    try:
        with urllib.request.urlopen(request, timeout=120) as response:
            return response.status, json.loads(response.read() or b"null")
    except urllib.error.HTTPError as e:
        text = e.read()
        try:
            return e.code, json.loads(text)
        except ValueError:
            return e.code, {"text": text.decode(errors="replace")}


def wait_for(url, what, seconds=60):
    until = time.time() + seconds
    while time.time() < until:
        try:
            urllib.request.urlopen(url, timeout=5).read()
            return
        except urllib.error.HTTPError:
            return
        except OSError:
            time.sleep(0.3)
    raise SystemExit(f"{what} didn't answer at {url}")


class Driver:
    """As much of W3C WebDriver as the walk needs."""

    def __init__(self, base, browser):
        self.base = base
        args = {"firefox": ["-headless"], "chrome": ["--headless=new", "--no-sandbox", "--disable-gpu"]}[browser]
        options = {"firefox": "moz:firefoxOptions", "chrome": "goog:chromeOptions"}[browser]
        status, answer = http_json("POST", f"{base}/session", {"capabilities": {"alwaysMatch": {options: {"args": args}}}})
        if status != 200:
            raise SystemExit(f"no browser session: {status} {answer}")
        self.session = answer["value"]["sessionId"]
        self.capabilities = answer["value"]["capabilities"]

    def ask(self, method, path, body=None):
        """(value, None), or (None, the error) where the browser refuses."""
        status, answer = http_json(method, f"{self.base}/session/{self.session}{path}", body)
        value = (answer or {}).get("value")
        if status != 200:
            return None, value or answer
        return value, None

    def do(self, method, path, body=None):
        value, error = self.ask(method, path, body)
        if error is not None:
            raise SystemExit(f"WebDriver {method} {path}: {error}")
        return value

    def go(self, url):
        self.do("POST", "/url", {"url": url})

    def url(self):
        return self.do("GET", "/url")

    def js(self, script):
        return self.do("POST", "/execute/sync", {"script": script, "args": []})

    def find(self, css):
        return self.do("POST", "/element", {"using": "css selector", "value": css})[ELEMENT]

    def click(self, css):
        self.do("POST", f"/element/{self.find(css)}/click", {})

    def type(self, css, text):
        self.do("POST", f"/element/{self.find(css)}/value", {"text": text})

    def cookie(self, name):
        return [c for c in self.do("GET", "/cookie") if c["name"] == name]

    def until(self, script, seconds=15):
        """The script's value once it is true; its last value after the wait."""
        until = time.time() + seconds
        while True:
            value, error = self.ask("POST", "/execute/sync", {"script": script, "args": []})
            if value or time.time() > until:
                return value
            time.sleep(0.2)

    def quit(self):
        http_json("DELETE", f"{self.base}/session/{self.session}")


HEADING = "return (document.querySelector('h1') || {}).textContent || ''"
MESSAGE = "return (document.querySelector('.message') || {}).textContent || ''"
REQUEST = "return (document.querySelector('input[name=request]') || {}).value || ''"


def main():
    if len(sys.argv) not in (3, 4) or sys.argv[2] not in ("firefox", "chrome"):
        raise SystemExit(__doc__)
    binary, browser = os.path.abspath(sys.argv[1]), sys.argv[2]
    driver_binary = sys.argv[3] if len(sys.argv) == 4 else shutil.which({"firefox": "geckodriver", "chrome": "chromedriver"}[browser])
    if not driver_binary:
        raise SystemExit(f"no driver for {browser} on the PATH: name it as the third argument")

    work = tempfile.mkdtemp(prefix="sazare-walk-")
    port, app_port, driver_port = free_port(), free_port(), free_port()
    base, callback = f"http://localhost:{port}", f"http://localhost:{app_port}/callback"
    key = secrets.token_hex(24)
    passwords = {"drsmith": secrets.token_hex(12), "amy": secrets.token_hex(12)}

    def hashed(user):
        out = subprocess.run([binary, "auth", "hash-password", user], input=passwords[user] + "\n", capture_output=True, text=True, check=True).stdout
        start = out.index("$argon2")
        return out[start:].split('"')[0].split()[0]

    settings = {
        "server": {"port": port},
        "storage": {"data_dir": os.path.join(work, "data")},
        "auth": {
            "enabled": True,
            "api_keys": [{"name": "admin", "key_sha256": hashlib.sha256(key.encode()).hexdigest()}],
            "jwt": {"issuer": base, "audience": base, "secret": secrets.token_hex(32)},
            "smart": {"authorization": {
                "enabled": True,
                "apps": [{"client_id": "growth-chart", "name": "Growth Chart", "redirect_uris": [callback],
                          "launch_uri": f"http://localhost:{app_port}/launch",
                          "allowed_scopes": ["launch/patient", "patient/*.rs", "user/Practitioner.rs", "offline_access", "launch", "launch/encounter"]}],
                "users": [{"username": "drsmith", "password_hash": hashed("drsmith"), "fhir_user": "Practitioner/smith"},
                          {"username": "amy", "password_hash": hashed("amy"), "fhir_user": "Patient/a"}],
            }},
        },
    }
    config = os.path.join(work, "config.yaml")
    with open(config, "w") as f:
        json.dump(settings, f)  # JSON is YAML

    class App(http.server.BaseHTTPRequestHandler):
        def do_GET(self):
            self.send_response(200)
            self.send_header("Content-Type", "text/html")
            self.end_headers()
            self.wfile.write(b"<title>the app</title><h1>back at the app</h1>")

        def log_message(self, *args):
            pass

    app = http.server.ThreadingHTTPServer(("127.0.0.1", app_port), App)
    threading.Thread(target=app.serve_forever, daemon=True).start()

    server_log = open(os.path.join(work, "server.log"), "w")
    driver_log = open(os.path.join(work, "driver.log"), "w")
    server = subprocess.Popen([binary, "run", "--config", config], cwd=work, stdout=server_log, stderr=subprocess.STDOUT)
    driver_process = subprocess.Popen([driver_binary, f"--port={driver_port}"], stdout=driver_log, stderr=subprocess.STDOUT)
    driver, checks = None, []

    def check(what, ok, detail=""):
        checks.append((what, bool(ok)))
        print(("ok    " if ok else "FAIL  ") + what + (f"\n      {detail}" if detail and not ok else ""), flush=True)

    try:
        wait_for(f"{base}/metadata", "the server")
        admin = {"Authorization": f"Bearer {key}"}
        for path, resource in [
            ("Patient/a", {"resourceType": "Patient", "id": "a", "name": [{"given": ["Amy"], "family": "Shaw"}]}),
            ("Patient/b", {"resourceType": "Patient", "id": "b", "name": [{"given": ["Bob"], "family": "<Lee>"}]}),
            ("Practitioner/smith", {"resourceType": "Practitioner", "id": "smith"}),
            ("Observation/of-a", {"resourceType": "Observation", "id": "of-a", "status": "final", "code": {"text": "weight"}, "subject": {"reference": "Patient/a"}}),
            ("Observation/of-b", {"resourceType": "Observation", "id": "of-b", "status": "final", "code": {"text": "weight"}, "subject": {"reference": "Patient/b"}}),
            ("Encounter/enc-b", {"resourceType": "Encounter", "id": "enc-b", "status": "finished", "subject": {"reference": "Patient/b"},
                                 "class": {"system": "http://terminology.hl7.org/CodeSystem/v3-ActCode", "code": "AMB"}}),
        ]:
            status, answer = http_json("PUT", f"{base}/{path}", resource, {**admin, "Content-Type": "application/fhir+json"})
            if status not in (200, 201):
                raise SystemExit(f"PUT {path}: {status} {answer}")

        wait_for(f"http://127.0.0.1:{driver_port}/status", "the driver")
        driver = Driver(f"http://127.0.0.1:{driver_port}", browser)
        query = urllib.parse.urlencode({
            "response_type": "code", "client_id": "growth-chart", "redirect_uri": callback,
            "scope": "launch/patient patient/Observation.rs user/Practitioner.rs offline_access", "state": STATE, "aud": base,
            "code_challenge": CHALLENGE, "code_challenge_method": "S256"})
        authorize = f"{base}/authorize?{query}"

        driver.go(authorize)
        check("the login page is shown", driver.js(HEADING) == "Sign in", driver.js(HEADING))
        width = driver.js("return getComputedStyle(document.body).maxWidth")
        check("its stylesheet is applied under the CSP (style-src 'self')", width == "448px", width)
        check("no script is on the page", driver.js("return document.scripts.length") == 0)
        cookie = driver.cookie("sazare-authz")
        check("the session's cookie is HttpOnly, SameSite=Lax, for the path /",
              len(cookie) == 1 and cookie[0].get("httpOnly") is True and cookie[0].get("sameSite") == "Lax" and cookie[0].get("path") == "/",
              str([{k: v for k, v in c.items() if k != "value"} for c in cookie]))
        before = cookie[0]["value"] if cookie else None
        check("a script of the page can't read the cookie", driver.js("return document.cookie") == "")

        driver.type("input[name=username]", "drsmith")
        driver.type("input[name=password]", "not-the-password-1")
        driver.click("button[type=submit]")
        message = driver.until(MESSAGE)
        check("a wrong password shows the login page again, with its message", "don't match" in (message or ""), str(message))

        # A failure holds the name back for a second: the next try waits it out.
        time.sleep(1.5)
        driver.type("input[name=username]", "drsmith")
        driver.type("input[name=password]", passwords["drsmith"])
        driver.click("button[type=submit]")
        driver.until("return ((document.querySelector('h1') || {}).textContent || '').includes('asks for access')")
        heading = driver.js(HEADING)
        check("after the login the consent page is shown, the app by its name", heading == "Growth Chart asks for access", heading)
        check("no script is on the consent page", driver.js("return document.scripts.length") == 0)
        after = driver.cookie("sazare-authz")
        check("the session's id changed at login", len(after) == 1 and after[0]["value"] != before)
        labels = driver.js("return Array.from(document.querySelectorAll('label')).map(l => l.textContent.trim())")
        check("the patients are offered by name, markup in a name shown as text",
              "Amy Shaw (a)" in labels and "Bob <Lee> (b)" in labels, str(labels))
        ticked = driver.js("return Array.from(document.querySelectorAll('input[name=scope]')).filter(i => i.checked).length")
        check("the four scopes asked for are offered, ticked", ticked == 4, str(ticked))
        decided = driver.js(REQUEST)

        driver.click("input[name=scope][value='user/Practitioner.rs']")
        driver.click("input[name=patient][value=a]")
        driver.click("button[value=allow]")
        driver.until(f"return location.host === 'localhost:{app_port}'")
        url = driver.url()
        parts = urllib.parse.urlsplit(url)
        answer = dict(urllib.parse.parse_qsl(parts.query))
        shown = url.split("?")[0]
        check("Allow takes the browser to the app's redirect_uri (the redirect after the post is let through)",
              parts.netloc == f"localhost:{app_port}" and parts.path == "/callback", shown)
        check("with a code, and the state as it was sent", bool(answer.get("code")) and answer.get("state") == STATE,
              f"code: {'yes' if answer.get('code') else 'no'}, state as sent: {answer.get('state') == STATE}")
        check("the app's page is what is shown", driver.js(HEADING) == "back at the app")

        form = urllib.parse.urlencode({"grant_type": "authorization_code", "code": answer.get("code", ""), "redirect_uri": callback,
                                       "code_verifier": VERIFIER, "client_id": "growth-chart"}).encode()
        try:
            token = json.load(urllib.request.urlopen(urllib.request.Request(f"{base}/token", data=form), timeout=30))
        except urllib.error.HTTPError as e:
            token = {"error": e.code, "body": e.read().decode(errors="replace")[:200]}
        check("the code is exchanged for a token: the patient picked, the three scopes left ticked, a refresh token",
              token.get("patient") == "a" and token.get("scope") == "launch/patient patient/Observation.rs offline_access"
              and token.get("token_type") == "Bearer" and bool(token.get("refresh_token")),
              str({k: v for k, v in token.items() if k not in ("access_token", "refresh_token")}))

        def read(path):
            try:
                return urllib.request.urlopen(urllib.request.Request(f"{base}{path}", headers={"Authorization": "Bearer " + token.get("access_token", "")}), timeout=30).status
            except urllib.error.HTTPError as e:
                return e.code

        check("the token reads the Observation of the patient picked", read("/Observation/of-a") == 200)
        check("and not another patient's (404)", read("/Observation/of-b") == 404)

        # Back from the app. A browser may refuse (the page isn't kept), fetch
        # the page again (a new request, to decide anew) or show the form it
        # kept: then deciding it again must not give a second code.
        _, refused = driver.ask("POST", "/back", {})
        time.sleep(1)
        again, _ = driver.ask("POST", "/execute/sync", {"script": REQUEST, "args": []})
        if refused is not None or not again:
            check("Back doesn't bring the decided consent form again (what the browser shows is no consent form)", True)
        elif again != decided:
            check("Back doesn't bring the decided consent form again (the browser asked anew: another request)", True)
        else:
            if not driver.js("return !!document.querySelector('input[name=patient]:checked')"):
                driver.click("input[name=patient][value=a]")
            driver.click("button[value=allow]")
            time.sleep(1.5)
            url = driver.url()
            check("Back shows the decided consent form as the browser kept it, and deciding it again gives no code",
                  "code=" not in url, url.split("?")[0])

        # A page of another origin that frames the authorization page.
        driver.go(f"http://localhost:{app_port}/framing")
        driver.js(f"const f = document.createElement('iframe'); f.id = 'f'; f.src = {json.dumps(authorize)}; document.body.appendChild(f); return true")
        time.sleep(2)
        frame = driver.find("#f")
        _, error = driver.ask("POST", "/frame", {"id": {ELEMENT: frame}})
        inside = "" if error is not None else (driver.ask("POST", "/execute/sync", {"script": "return document.body ? document.body.innerHTML : ''", "args": []})[0] or "")
        check("the page is not shown in a frame of another site (frame-ancestors 'none', X-Frame-Options)",
              "Sign in" not in inside and "asks for access" not in inside, inside[:120])

        # The user's own page: the grant just given, ended by its button.
        def refreshed():
            form = urllib.parse.urlencode({"grant_type": "refresh_token", "refresh_token": token.get("refresh_token", ""), "client_id": "growth-chart"}).encode()
            try:
                return json.load(urllib.request.urlopen(urllib.request.Request(f"{base}/token", data=form), timeout=30))
            except urllib.error.HTTPError as e:
                return {"error": e.code}

        driver.do("POST", "/frame", {"id": None})
        driver.go(f"{base}/authorize/grants")
        heading = driver.js(HEADING)
        check("the user's page of grants is shown to the user still signed in", heading == "Access you have given", heading)
        width = driver.js("return getComputedStyle(document.body).maxWidth")
        check("styled under the CSP, with no script", width == "448px" and driver.js("return document.scripts.length") == 0, width)
        listed = driver.js("return Array.from(document.querySelectorAll('form.grant')).map(f => f.querySelector('h2').textContent + ' / ' + f.textContent.includes('For the patient a.'))")
        check("it lists the grant given, by the app's name and its patient", listed == ["Growth Chart / True"] or listed == ["Growth Chart / true"], str(listed))
        again = refreshed()
        token["refresh_token"] = again.get("refresh_token", "")
        check("the grant's refresh token gets the next access token", bool(again.get("access_token")), str(again.get("error")))
        driver.click("form.grant button[type=submit]")
        driver.until("return document.querySelectorAll('form.grant').length === 0 && !!document.querySelector('h1')")
        left = driver.js("return document.querySelectorAll('form.grant').length")
        check("End this access ends it: the page lists none (the redirect after the post is let through)",
              left == 0 and driver.js(HEADING) == "Access you have given" and driver.url().endswith("/authorize/grants"), f"{left} at {driver.url()}")
        check("and its refresh token is refused", refreshed().get("error") == 400)
        driver.click("button[type=submit]")
        driver.until("return ((document.querySelector('h1') || {}).textContent || '') === 'Signed out'")
        check("Sign out ends the session: the cookie is gone", driver.js(HEADING) == "Signed out" and driver.cookie("sazare-authz") == [],
              str([c["name"] for c in driver.do("GET", "/cookie")]))
        driver.go(f"{base}/authorize/grants")
        check("and the page asks to sign in again", driver.js(HEADING) == "Sign in", driver.js(HEADING))

        # An EHR launch: from the launch page to the app, and back for a token.
        driver.go(f"{base}/launch")
        check("the launch page asks who is there first", driver.js(HEADING) == "Sign in", driver.js(HEADING))
        driver.type("input[name=username]", "drsmith")
        driver.type("input[name=password]", passwords["drsmith"])
        driver.click("button[type=submit]")
        driver.until("return ((document.querySelector('h1') || {}).textContent || '') === 'Open an app for a patient'")
        check("and then offers the patients and the app, styled, with no script",
              driver.js(HEADING) == "Open an app for a patient" and driver.js("return getComputedStyle(document.body).maxWidth") == "448px"
              and driver.js("return document.scripts.length") == 0 and driver.url().endswith("/launch"), f"{driver.js(HEADING)} at {driver.url()}")
        driver.click("input[name=patient][value=b]")
        driver.click("input[name=app][value=growth-chart]")
        driver.click("button[value=encounter]")
        driver.until("return !!document.querySelector('input[name=encounter]')")
        offered = driver.js("return Array.from(document.querySelectorAll('input[name=encounter]')).map(i => i.value)")
        check("the next page offers that patient's encounters, and none", offered == ["", "enc-b"], str(offered))
        driver.click("input[name=encounter][value=enc-b]")
        driver.click("button[value=launch]")
        driver.until(f"return location.host === 'localhost:{app_port}'")
        parts = urllib.parse.urlsplit(driver.url())
        sent = dict(urllib.parse.parse_qsl(parts.query))
        check("Open the app takes the browser to the app's launch address (the redirect after the post is let through)",
              parts.netloc == f"localhost:{app_port}" and parts.path == "/launch", driver.url().split("?")[0])
        check("with iss, this server's FHIR base, and a launch", sent.get("iss") == base and bool(sent.get("launch")),
              f"iss: {sent.get('iss')}, a launch: {bool(sent.get('launch'))}")
        # The app's request, naming the launch.
        launched = urllib.parse.urlencode({
            "response_type": "code", "client_id": "growth-chart", "redirect_uri": callback, "launch": sent.get("launch", ""),
            "scope": "launch patient/Observation.rs", "state": STATE, "aud": base,
            "code_challenge": CHALLENGE, "code_challenge_method": "S256"})
        driver.go(f"{base}/authorize?{launched}")
        picked = driver.js("return Array.from(document.querySelectorAll('input[name=patient]')).map(i => i.value + ':' + i.checked)")
        check("the app's request that names the launch shows consent for the launch's patient, picked, and no other",
              driver.js(HEADING) == "Growth Chart asks for access" and picked in (["b:True"], ["b:true"]), f"{driver.js(HEADING)} {picked}")
        driver.click("button[value=allow]")
        driver.until(f"return location.host === 'localhost:{app_port}' && location.pathname === '/callback'")
        answer = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(driver.url()).query))
        form = urllib.parse.urlencode({"grant_type": "authorization_code", "code": answer.get("code", ""), "redirect_uri": callback,
                                       "code_verifier": VERIFIER, "client_id": "growth-chart"}).encode()
        try:
            launched_token = json.load(urllib.request.urlopen(urllib.request.Request(f"{base}/token", data=form), timeout=30))
        except urllib.error.HTTPError as e:
            launched_token = {"error": e.code, "body": e.read().decode(errors="replace")[:200]}
        check("and the token says the patient and the encounter of the launch",
              launched_token.get("patient") == "b" and launched_token.get("encounter") == "enc-b" and launched_token.get("scope") == "launch patient/Observation.rs",
              str({k: v for k, v in launched_token.items() if k != "access_token"}))

        name = driver.capabilities.get("browserName")
        version = driver.capabilities.get("browserVersion")
        failed = [what for what, ok in checks if not ok]
        print(f"{name} {version}: {len(checks) - len(failed)} of {len(checks)} checks passed")
        return 1 if failed else 0
    finally:
        if driver is not None:
            driver.quit()
        driver_process.terminate()
        server.terminate()
        app.shutdown()
        for process in (driver_process, server):
            try:
                process.wait(timeout=20)
            except subprocess.TimeoutExpired:
                process.kill()
        server_log.close()
        driver_log.close()
        if any(not ok for _, ok in checks) or not checks:
            for log in ("server.log", "driver.log"):
                print(f"--- {log} (last lines)")
                with open(os.path.join(work, log), errors="replace") as f:
                    print("".join(f.readlines()[-30:]))
        shutil.rmtree(work, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
