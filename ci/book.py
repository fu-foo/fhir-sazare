#!/usr/bin/env python3
"""The documentation at sazare.dev/docs, made from the documents of the repository.

    python3 -I ci/book.py src <dir>     write the book's chapters into <dir>
    python3 -I ci/book.py check <dir>   check the book mdBook built in <dir>

Nothing of the book is written by hand: the README is cut at its `## ` headings
into chapters, and STABILITY, UPGRADING, CHANGELOG and SECURITY are a chapter
each. A page of the site so never says other than the document it is made from
(CLAUDE.md, rule 8), and a change to the README is a change to the site.

What is by hand is the order (PARTS, below): which chapter is under which part
of the contents. A README heading PARTS doesn't name stops `src` (a new section
is put somewhere, never left out), and so does a name there the README no longer
has.

Links are rewritten: one to a heading (`#search`) goes to the chapter that now
holds it, one to another of the five documents to its chapter, one to any other
file of the repository to that file on GitHub (it must exist). A link `src`
can't place stops it. `check` then reads what mdBook built and holds every link
inside the book to a page and an id that are there: mdBook's ids and GitHub's
are made by different code, and this is where a difference would show.
"""

import html.parser
import os
import re
import shutil
import sys
import urllib.parse

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
REPO = "https://github.com/fu-foo/fhir-sazare"

# The contents: (part, [README `## ` heading, or a document's file name]).
PARTS = [
    ("Start", [
        "Features",
        "Where sazare fits",
        "Quick Start — run a FHIR server in 30 seconds",
        "Running the server",
    ]),
    ("Using it", [
        "Configuration",
        "Authorization",
        "API Endpoints",
        "Search",
        "Bundle (Transaction / Batch)",
        "Bulk Data (NDJSON)",
        "Static apps",
    ]),
    ("Running it", [
        "Architecture",
        "Security",
        "UPGRADING.md",
        "SECURITY.md",
    ]),
    ("Reference", [
        "STABILITY.md",
        "CHANGELOG.md",
    ]),
    ("The project", [
        "Development",
        "Roadmap",
        "Supporting",
        "License",
    ]),
]
DOCUMENTS = {
    "STABILITY.md": "stability.md",
    "UPGRADING.md": "upgrading.md",
    "CHANGELOG.md": "changelog.md",
    "SECURITY.md": "security-policy.md",
}
INTRODUCTION = "introduction.md"
# Files of the repository the book shows itself, copied beside the chapters.
COPIED = {"site/images/dashboard.png": "images/dashboard.png"}


def die(message):
    sys.exit(f"ci/book.py: {message}")


def read(name):
    with open(os.path.join(ROOT, name), encoding="utf-8") as f:
        return f.read()


def slug(heading):
    """The id GitHub gives a heading, which the README's own links are written
    for: lower case, punctuation gone, each space a hyphen."""
    text = re.sub(r"`|\*|\[([^\]]*)\]\([^)]*\)", lambda m: m.group(1) or "", heading)
    out = []
    for c in text.strip().lower():
        if c.isalnum() or c in "_-":
            out.append(c)
        elif c.isspace():
            out.append("-")
    return "".join(out)


def lines_outside_code(text):
    """Each line with whether it is inside a fenced code block."""
    fence = None
    for line in text.split("\n"):
        stripped = line.lstrip()
        marker = re.match(r"(`{3,}|~{3,})", stripped)
        if fence is None and marker:
            fence = marker.group(1)[0] * 3
            yield line, True
        elif fence is not None:
            if stripped.startswith(fence) and stripped.strip(fence[0]).strip() == "":
                fence = None
            yield line, True
        else:
            yield line, False


def cut(readme):
    """The README as (heading or None for what is before the first, lines)."""
    sections = [(None, [])]
    for line, in_code in lines_outside_code(readme):
        if not in_code and line.startswith("## "):
            sections.append((line[3:].strip(), []))
        else:
            sections[-1][1].append(line)
    return sections


def file_name(heading):
    return slug(heading).strip("-").replace("--", "-") + ".md"


def headings(text):
    """(level, id) of each heading, numbered as GitHub and mdBook number a
    heading whose text was already used above it."""
    seen = {}
    for line, in_code in lines_outside_code(text):
        m = None if in_code else re.match(r"(#{1,6}) +(.*)", line)
        if m:
            s = slug(m.group(2))
            n = seen.get(s, 0)
            seen[s] = n + 1
            yield len(m.group(1)), s if n == 0 else f"{s}-{n}"


LINK = re.compile(r"(?<=\]\()([^)\s]+)(?=\))")


def rewrite(text, here, where, anchors):
    """`text` (the chapter `here`) with its links made the book's.
    `where`: a document's name to its chapter; `anchors`: the README's ids to
    (chapter, id in it or None for the chapter itself)."""

    def chapter_link(chapter, fragment):
        target = "" if chapter == here and fragment else chapter
        return target + (f"#{fragment}" if fragment else "")

    def one(m):
        url = m.group(1)
        if re.match(r"[a-z][a-z0-9+.-]*:", url):
            return url
        path, _, fragment = url.partition("#")
        if path in ("", "README.md"):
            if not fragment:
                return chapter_link(INTRODUCTION, "")
            if path == "" and here in DOCUMENTS.values():
                return url  # a document's link to a heading of its own
            if fragment not in anchors:
                die(f"{here}: a link to #{fragment}, and the README has no such heading")
            chapter, inside = anchors[fragment]
            return chapter_link(chapter, inside or "") or chapter
        if path in where:
            return chapter_link(where[path], fragment)
        if path in COPIED:
            return COPIED[path]
        if not os.path.exists(os.path.join(ROOT, path)):
            die(f"{here}: a link to {path}, which isn't in the repository")
        kind = "tree" if os.path.isdir(os.path.join(ROOT, path)) else "blob"
        return f"{REPO}/{kind}/main/{path.rstrip('/')}" + (f"#{fragment}" if fragment else "")

    out = []
    for line, in_code in lines_outside_code(text):
        out.append(line if in_code else LINK.sub(one, line))
    return "\n".join(out)


def raise_headings(lines):
    """A section's lines as a chapter's: `###` becomes `##`, and so on."""
    out = []
    for line, in_code in lines_outside_code("\n".join(lines)):
        if not in_code and re.match(r"#{3,6} ", line):
            line = line[1:]
        out.append(line)
    return out


def src(out):
    readme = read("README.md")
    sections = cut(readme)
    by_heading = {h: body for h, body in sections if h is not None}
    if len(by_heading) != len(sections) - 1:
        die("the README has two `## ` headings with one text")

    named = [name for _, names in PARTS for name in names]
    if len(set(named)) != len(named):
        die("PARTS names a chapter twice")
    for heading in by_heading:
        if heading not in named:
            die(f"the README's section \"{heading}\" is in no part of PARTS: put it in one")
    for name in named:
        if name not in by_heading and name not in DOCUMENTS:
            die(f"PARTS names \"{name}\", which is neither a `## ` heading of the README nor a document")
    for name in DOCUMENTS:
        if name not in named:
            die(f"{name} is in no part of PARTS")

    chapter_of = {h: file_name(h) for h in by_heading}
    files = list(chapter_of.values()) + list(DOCUMENTS.values()) + [INTRODUCTION]
    if len(set(files)) != len(files):
        die("two chapters would have one file name")

    # Where each id of the README is now.
    anchors = {}
    for level, ident in headings(readme):
        if level == 1:
            anchors[ident] = (INTRODUCTION, None)
    current = None
    ids = list(headings(readme))
    position = 0
    for line, in_code in lines_outside_code(readme):
        if in_code or not re.match(r"#{1,6} +", line):
            continue
        level, ident = ids[position]
        position += 1
        if level == 2:
            current = chapter_of[line[3:].strip()]
            anchors[ident] = (current, None)
        elif level > 2:
            anchors[ident] = (current or INTRODUCTION, ident)

    if os.path.exists(out):
        shutil.rmtree(out)
    os.makedirs(out)

    def write(name, text):
        with open(os.path.join(out, name), "w", encoding="utf-8") as f:
            f.write(text.rstrip("\n") + "\n")

    version = re.search(r'^version = "([^"]+)"', read("Cargo.toml"), re.M).group(1)
    intro = rewrite("\n".join(sections[0][1]).rstrip(), INTRODUCTION, DOCUMENTS, anchors)
    intro += (
        f"\n\n---\n\nThis is the documentation of sazare as it is on `main`: version {version}, and what the "
        f"[changelog]({DOCUMENTS['CHANGELOG.md']}) lists as unreleased. It is made from the "
        f"[README]({REPO}#readme) and the documents beside it, and says what they say.\n"
    )
    write(INTRODUCTION, intro)

    used = 0
    for heading, body in by_heading.items():
        chapter = chapter_of[heading]
        text = "\n".join([f"# {heading}"] + raise_headings(body))
        text = re.sub(r"\n+---\s*$", "\n", text.rstrip("\n") + "\n")  # the rule between README sections
        write(chapter, rewrite(text, chapter, DOCUMENTS, anchors))
        used += len(body) + 1
    used += len(sections[0][1])
    if used != len(readme.split("\n")):
        die(f"{used} of the README's {len(readme.split(chr(10)))} lines are in the book")

    for name, chapter in DOCUMENTS.items():
        write(chapter, rewrite(read(name), chapter, DOCUMENTS, anchors))

    for source, target in COPIED.items():
        os.makedirs(os.path.dirname(os.path.join(out, target)), exist_ok=True)
        shutil.copyfile(os.path.join(ROOT, source), os.path.join(out, target))

    def title(name):
        if name in DOCUMENTS:
            return re.match(r"# +(.*)", read(name)).group(1).strip(), DOCUMENTS[name]
        return name, chapter_of[name]

    summary = ["# Summary", "", f"[sazare]({INTRODUCTION})", ""]
    for part, names in PARTS:
        summary += [f"# {part}", ""]
        for name in names:
            text, chapter = title(name)
            summary.append(f"- [{text}]({chapter})")
        summary.append("")
    write("SUMMARY.md", "\n".join(summary))
    print(f"{out}: {len(by_heading) + len(DOCUMENTS) + 1} chapters, every line of the README in one")


class Page(html.parser.HTMLParser):
    def __init__(self):
        super().__init__()
        self.ids, self.links = set(), []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if attrs.get("id"):
            self.ids.add(attrs["id"])
        if tag == "a" and attrs.get("href"):
            self.links.append(attrs["href"])
        if tag == "img" and attrs.get("src"):
            self.links.append(attrs["src"])


def check(built):
    pages = {}
    for directory, _, names in os.walk(built):
        for name in names:
            if name.endswith(".html"):
                path = os.path.join(directory, name)
                page = Page()
                with open(path, encoding="utf-8") as f:
                    page.feed(f.read())
                pages[os.path.normpath(path)] = page
    expected = 1 + len(DOCUMENTS) + sum(len(names) for _, names in PARTS) - len(DOCUMENTS)
    chapters = [p for p in pages if os.path.basename(p) not in ("index.html", "print.html", "404.html", "toc.html")]
    if len(chapters) != expected:
        die(f"{built}: {len(chapters)} chapter pages, and the book has {expected}")
    broken, counted = [], 0
    for path, page in sorted(pages.items()):
        if os.path.basename(path) in ("print.html", "toc.html"):
            continue  # one page of all the chapters, and the contents: the chapters' own links are checked
        for href in page.links:
            if re.match(r"[a-z][a-z0-9+.-]*:|//", href):
                continue
            target, _, fragment = href.partition("#")
            target = urllib.parse.unquote(target.split("?")[0])
            fragment = urllib.parse.unquote(fragment)
            file = path if target == "" else os.path.normpath(os.path.join(os.path.dirname(path), target))
            if os.path.isdir(file):
                file = os.path.join(file, "index.html")
            counted += 1
            if not os.path.exists(file):
                broken.append(f"{os.path.relpath(path, built)}: {href} (no such file)")
            elif fragment and file in pages and fragment not in pages[file].ids:
                broken.append(f"{os.path.relpath(path, built)}: {href} (no such id)")
    if broken:
        die(f"{len(broken)} links of the book lead nowhere:\n  " + "\n  ".join(broken))
    if counted == 0:
        die(f"{built}: no link inside the book was found to check")
    print(f"{built}: {len(chapters)} chapter pages, {counted} links inside the book, each to a page and an id that are there")


if __name__ == "__main__":
    if len(sys.argv) != 3 or sys.argv[1] not in ("src", "check"):
        sys.exit(__doc__)
    (src if sys.argv[1] == "src" else check)(sys.argv[2])
