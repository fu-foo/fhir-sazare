#!/usr/bin/env python3
"""The user's part of a SMART App Launch, played without a browser: log in at
sazare's authorization server, allow what is asked, and go where the server
sends the browser (design/smart-authorization.md, section 10).

  SAZARE_LAUNCH_PASSWORD=… ci/inferno_launch.py AUTHORIZATION_URL USERNAME [PATIENT_ID]
  SAZARE_LAUNCH_PASSWORD=… ci/inferno_launch.py --ehr SERVER_URL LAUNCH_URI APP USERNAME PATIENT_ID [ENCOUNTER_ID]

AUTHORIZATION_URL is the address an app (Inferno) would send the user's
browser to. The pages hold no script, so plain HTTP requests are the user:

  1. GET the authorization URL: the login page, and the session's cookie;
  2. POST the login form: the consent page (a new cookie);
  3. POST the consent form with every scope offered ticked, and PATIENT_ID
     picked when the page offers patients (the only one offered, without it);
  4. GET the address the server answers with (the app's redirect_uri, with the
     code and the state), which is where the app takes over.

With `--ehr`, the user's part of a launch from the EHR's side (section 5.5): at
SERVER_URL/launch, log in, pick PATIENT_ID and the app APP (its `client_id`), then
ENCOUNTER_ID or none, and go where the server sends the browser: the app's
launch address, which must be LAUNCH_URI, with `iss` and `launch`. The app then
makes its authorization request, which the first form of this script answers
as the same user.

A page other than the one expected ends the launch with what the page says
(its heading and its message), exit 1. Nothing that is a secret is printed:
not the password, the cookie, the form token, the code or the state.

What this can't show is what a browser alone enforces (the pages' CSP, the
cookie's attributes): ci/authorization_walk.py walks the pages in a browser.
"""
import html.parser
import os
import sys
import urllib.error
import urllib.parse
import urllib.request


class Page(html.parser.HTMLParser):
    """The form of a page: its action, its fields, and what the page says."""

    def __init__(self, text):
        super().__init__()
        self.action, self.fields, self.heading, self.message, self.text = None, [], "", "", ""
        self._in = None
        self.feed(text)

    def handle_starttag(self, tag, attrs):
        a = dict(attrs)
        if tag == "form":
            self.action = a.get("action")
        elif tag == "input":
            self.fields.append(a)
        elif tag == "h1":
            self._in = "heading"
        elif tag == "p":
            # A failure's message; any other paragraph is what the page says.
            self._in = "message" if "message" in (a.get("class") or "") else "text"

    def handle_endtag(self, tag):
        if tag in ("h1", "p"):
            self._in = None

    def handle_data(self, data):
        if self._in:
            setattr(self, self._in, getattr(self, self._in) + data)

    def value(self, name):
        return next((f.get("value", "") for f in self.fields if f.get("name") == name), None)

    def values(self, name):
        return [f.get("value", "") for f in self.fields if f.get("name") == name]


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, *args, **kwargs):
        return None


def without_query(url):
    parts = urllib.parse.urlsplit(url)
    return f"{parts.scheme}://{parts.netloc}{parts.path}"


def main(authorization_url, username, patient=None):
    password = os.environ.get("SAZARE_LAUNCH_PASSWORD")
    if not password:
        sys.exit("SAZARE_LAUNCH_PASSWORD is not set")
    opener = urllib.request.build_opener(NoRedirect)
    cookie = None

    def ask(url, form=None):
        """(status, the Location, the body); the session's cookie is kept."""
        nonlocal cookie
        data = urllib.parse.urlencode(form).encode() if form is not None else None
        request = urllib.request.Request(url, data=data)
        if cookie:
            request.add_header("Cookie", cookie)
        try:
            response = opener.open(request, timeout=60)
        except urllib.error.HTTPError as e:
            response = e
        set_cookie = response.headers.get("Set-Cookie")
        if set_cookie:
            cookie = set_cookie.split(";")[0]
        return response.status, response.headers.get("Location"), response.read().decode("utf-8", "replace")

    def stop(step, status, page):
        sys.exit(f"{step}: {status} {page.heading.strip()!r} {(page.message or page.text).strip()!r}")

    origin = "{0.scheme}://{0.netloc}".format(urllib.parse.urlsplit(authorization_url))
    status, location, body = ask(authorization_url)
    if location:
        # Refused before anyone logged in: the app is told, and takes over.
        print(f"the request was answered at once, at {without_query(location)}")
        return finish(opener, location)
    page = Page(body)
    if status != 200 or page.value("form_token") is None or page.value("request") is None or not page.action:
        stop("the authorization request", status, page)
    print(f"the login page ({page.heading.strip()})")

    status, location, body = ask(origin + page.action, [
        ("form_token", page.value("form_token")), ("request", page.value("request")),
        ("username", username), ("password", password)])
    page = Page(body)
    if location:
        print(f"after the login the app was answered at once, at {without_query(location)}")
        return finish(opener, location)
    if status != 200 or not page.values("scope"):
        stop("the login", status, page)
    scopes, patients = page.values("scope"), page.values("patient")
    print(f"the consent page ({page.heading.strip()}): {len(scopes)} scopes offered: {' '.join(scopes)}")

    form = [("form_token", page.value("form_token")), ("request", page.value("request")), ("decision", "allow")]
    form += [("scope", s) for s in scopes]
    if patients:
        if patient is None and len(patients) == 1:
            patient = patients[0]
        if patient not in patients:
            sys.exit(f"the consent page offers {len(patients)} patients, and {patient!r} isn't one of them")
        form.append(("patient", patient))
        print(f"for patient {patient}")
    status, location, body = ask(origin + page.action, form)
    if not location:
        stop("the consent", status, Page(body))
    return finish(opener, location)


def ehr(server, launch_uri, app, username, patient, encounter=None):
    password = os.environ.get("SAZARE_LAUNCH_PASSWORD")
    if not password:
        sys.exit("SAZARE_LAUNCH_PASSWORD is not set")
    opener = urllib.request.build_opener(NoRedirect)
    cookie = None

    def ask(url, form=None):
        nonlocal cookie
        data = urllib.parse.urlencode(form).encode() if form is not None else None
        request = urllib.request.Request(url, data=data)
        if cookie:
            request.add_header("Cookie", cookie)
        try:
            response = opener.open(request, timeout=60)
        except urllib.error.HTTPError as e:
            response = e
        set_cookie = response.headers.get("Set-Cookie")
        if set_cookie:
            cookie = set_cookie.split(";")[0]
        return response.status, response.headers.get("Location"), response.read().decode("utf-8", "replace")

    def stop(step, status, page):
        sys.exit(f"{step}: {status} {page.heading.strip()!r} {(page.message or page.text).strip()!r}")

    server = server.rstrip("/")
    status, _, body = ask(f"{server}/launch")
    page = Page(body)
    if status != 200 or page.value("form_token") is None or not page.action:
        stop("the launch page, before login", status, page)
    print(f"the login page ({page.heading.strip()})")
    status, location, body = ask(server + page.action, [("form_token", page.value("form_token")), ("username", username), ("password", password)])
    if status != 303 or location != "/launch":
        stop("the login", status, Page(body))
    status, _, body = ask(f"{server}/launch")
    page = Page(body)
    if status != 200 or patient not in page.values("patient") or app not in page.values("app"):
        stop(f"the launch page (patient {patient!r} and app {app!r} are to be offered)", status, page)
    print(f"the launch page ({page.heading.strip()}): {len(page.values('patient'))} patients, {len(page.values('app'))} apps offered")
    form_token = page.value("form_token")
    status, _, body = ask(server + page.action, [("form_token", form_token), ("patient", patient), ("app", app), ("step", "encounter")])
    page = Page(body)
    offered = [e for e in page.values("encounter") if e]
    if status != 200 or (encounter and encounter not in offered):
        stop(f"the encounter page (encounter {encounter!r} is to be offered)", status, page)
    print(f"the encounter page ({page.heading.strip()}): {len(offered)} encounters offered; picked: {encounter or 'none'}")
    status, location, body = ask(server + page.action, [
        ("form_token", form_token), ("patient", patient), ("app", app), ("encounter", encounter or ""), ("step", "launch")])
    if status != 303 or not location:
        stop("the launch", status, Page(body))
    if without_query(location) != launch_uri:
        sys.exit(f"the browser is sent to {without_query(location)}, and the app's launch address is {launch_uri}")
    return finish(opener, location)


def finish(opener, location):
    """Go where the server sends the browser: the app's redirect_uri."""
    query = dict(urllib.parse.parse_qsl(urllib.parse.urlsplit(location).query))
    print(f"sent to {without_query(location)} with {', '.join(sorted(query))}")
    try:
        response = opener.open(urllib.request.Request(location), timeout=60)
        print(f"the app answered {response.status}")
    except urllib.error.HTTPError as e:
        # A redirect on to the app's own page is the app's business.
        print(f"the app answered {e.code}")
        if e.code >= 400:
            sys.exit(1)
    if "error" in query:
        print(f"error: {query['error']} ({query.get('error_description', '')})")
        return 1
    return 0


if __name__ == "__main__":
    if len(sys.argv) in (7, 8) and sys.argv[1] == "--ehr":
        sys.exit(ehr(*sys.argv[2:]))
    if len(sys.argv) not in (3, 4):
        sys.exit(__doc__)
    sys.exit(main(*sys.argv[1:]))
