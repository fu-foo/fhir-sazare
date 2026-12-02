#!/usr/bin/env python3
"""A reference for search's range rules, written from R4 search.html
(https://hl7.org/fhir/R4/search.html), not from sazare's code
(design/search-compare.md, §7).

It answers one question: does a target value match a search value, for the
types whose matching is a rule rather than an equality — number, date,
quantity — and string folding. Each rule quotes the sentence it comes from.
Where search.html says two things, or leaves the choice to the system, the
reading taken is in READINGS, with both sentences; no reading is settled by
what sazare does now.

    python3 ci/search_reference.py selftest

runs search.html's own examples, as written there, and the readings' cases.
"""

import datetime
import decimal
import re
import sys
import unicodedata
from decimal import Decimal

decimal.getcontext().prec = 50

# Where search.html says two things or leaves the choice to the system: the
# reading this reference takes, decided by the maintainer
# (design/search-compare.md, §10, decision 5).
READINGS = {
    "number-comparison": (
        "gt/lt/ge/le/sa/eb on a number compare with the search value as a point. The "
        "number section: 'gt100 — Values that are greater than exactly 100', 'When a "
        "comparison prefix in the set lgt, lt, ge, le, sa & eb is provided, the implicit "
        "precision of the number is ignored'. The prefix table's range column would "
        "take the range above [99.5, 100.5) instead. (HAPI compares as points too; it "
        "keeps a number to two decimal places — HFJ_SPIDX_NUMBER.SP_VALUE, scale 2 — so "
        "gt0.8 doesn't find 0.8049 there, stored 0.80.) Confirmed in the maintainer's own review (a person's, 2026-12-01): "
        "'over 100' finding 100.4 is what is expected."),
    "number-target": (
        "A stored number is a point, not a range by its precision. 'Searches are always "
        "performed on values that are implicitly or explicitly a range. For instance, "
        "the number 2.0 has an implicit range of 1.95 to 2.05' could be read of the "
        "target too; but the number section's integer note ('the significance issues "
        "cancel out and searching is based on exact matches ... if there are non-zero "
        "digits after a decimal point, there cannot be any matches') holds only if the "
        "target is a point. Confirmed in the maintainer's own review (a person's, "
        "2026-12-01): a value written 2.0 or 2.00 should be found alike."),
    "number-1e2": (
        "The implied range is half a unit of the last digit written: '100' is [99.5, "
        "100.5), '100.00' [99.995, 100.005), '5.40e-3' 0.0054 ± 0.000005, as search.html "
        "says. Its own '1e2 ... [95 ... 105)' disagrees ('1 significant figures' is ± 50): "
        "the rule is taken, that example is not. ([95, 105) is what 1.0e2 would be: the "
        "example may mean that.) Confirmed in the maintainer's own review (a person's, 2026-12-02)."),
    "timing-eq": (
        "A Timing by its outer limits: 'a schedule that specifies every second day between "
        "31-Jan 2013 and 24-Mar 2013 includes 1-Feb 2013'. Taken as the Timing's range "
        "holding that day, not as eq: eq2013-02-01 is 'the range of the search value fully "
        "contains the range of the target value', and a day doesn't hold 31-Jan to "
        "24-Mar; ap2013-02-01 (overlap) finds it. Decided by the maintainer, 2026-12-01; "
        "confirmed in their own review (a person's): eq is 'contained', not 'overlaps' — "
        "'on that day' is ge and le (HAPI answers eq so, and has no ap on dates). The "
        "README says how to search it."),
    "sa-eb-integers": (
        "'sa (starts-after) and eb (ends-before) are not used with integer values but are "
        "used for decimals.' Not used is not refused: on an integer, sa is gt and eb is lt "
        "(the value a point). Decided by the maintainer, 2026-12-01. Confirmed in the maintainer's own review (a person's, 2026-12-02)."),
    "ap": (
        "ap: 'the recommended value for the approximation is 10% of the stated value (or "
        "for a date, 10% of the gap between now and the date), but systems may choose "
        "other values'; the range column: 'the range of the search value overlaps with "
        "the range of the target value'. Taken: a number within 10% of the search "
        "value, or within its implied range if that is wider; a date by the range "
        "column, overlap ('now' would make the answer depend on when it runs). On a "
        "number the range is closed, both ends in ('approximately'), where eq's implied "
        "range is half-open: ap0 finds 0.5, eq0 doesn't. Decided by the maintainer, "
        "2026-12-01. Confirmed in the maintainer's own review (a person's, 2026-12-02)."),
    "date-above-below": (
        "Where a date's range above starts. The ranges table: 'The range after "
        "2015-08-12T05:23:45 includes any time after 2015-08-12T05:23:45.000000000000000' "
        "('The range before ... includes any time up to ...05:23:45.000...') — a value of "
        "second precision, bounded at its start: precision ignored, as the number section "
        "says for numbers. The prefix table: 'ge — the range above the search value "
        "intersects ... or the range of the search value fully contains the range of the "
        "target value' — the 'or' says something only if the range above starts where "
        "the search value's range ends. Taken: the range above starts at the end of the "
        "search value's range, the range below ends at its start (gt2013-01-14 is after "
        "the 14th, as 'gt2013-01-14T10:00 — 2013-01-14 matches, because it includes the "
        "part of 14-Jan 2013 after 10am' fits too). Decided by the maintainer, 2026-12-01, "
        "after the external review pointed at the ranges table's example. Confirmed in the "
        "maintainer's own review (a person's, 2026-12-01): 'gt the 14th' not finding the 14th "
        "is what 'greater than' says."),
    "date-zone": (
        "A search value without an offset is compared with each target's date and time "
        "as written; one with an offset as a point in time, where a date-only target "
        "is a UTC day ('Dates do not have time zones, and time zones should not be "
        "considered. Where both search parameters and resource element date times do not "
        "have time zones, the servers local time zone should be assumed.'). Decided: "
        "design/search-compare.md, decision 3. Confirmed in the maintainer's own review "
        "(a person's, 2026-12-01), with what it showed: a value written in UTC (Z) is a "
        "UTC day as written, so sazare writes meta.lastUpdated with the host's offset. "
        "A Period or Timing whose limits are in order in time but not as written (two "
        "zones) is, as written, the span of both, not an inverted range."),
    "ne-several": (
        "A resource with several values: 'ne — the value for the parameter in the resource "
        "is not equal to the provided value' doesn't say. Taken: as every other prefix, a "
        "resource matches when any of its values does — ne, any value not equal (a blood "
        "pressure 120/80 is ne120, by its 80); for a quantity, any of its values of the "
        "given unit ('matches a quantity with the given unit'). 'Has none equal' has no form "
        "in R4 (:not is a token's: 'reverse the code matching'). "
        "Decided in the maintainer's own review (a person's, 2026-12-01): with several "
        "values no answer is right, and finding it beats leaving it out silently; HAPI "
        "answers so. (0.23 took 'none equal'.)"),
    "string-punctuation": (
        "'Punctuation and non-significant whitespace (e.g. repeated space characters, "
        "tab vs space) should also be ignored.' Taken as written: punctuation removed, "
        "runs of whitespace one space, none at the ends. Confirmed in the maintainer's own review (a person's, 2026-12-02)."),
    "string-case": (
        "'insensitive to casing': Unicode case folding (str.casefold: 'Straße' is "
        "'strasse'). Confirmed in the maintainer's own review (a person's, 2026-12-02)."),
}


# --- escapes ----------------------------------------------------------------

def split_raw(value, sep):
    """Split on `sep` not escaped, keeping the escapes: a piece may be split
    again (a quantity's `|` inside an alternative), so escapes are removed
    once, after the last split. 'When any of these characters [$ , |] appear
    in an actual parameter value, they must be prepended by the character \\,
    which also must be used to prepend itself.'"""
    parts, cur, i = [], "", 0
    while i < len(value):
        c = value[i]
        if c == "\\" and i + 1 < len(value):
            cur += value[i:i + 2]
            i += 2
            continue
        if c == sep:
            parts.append(cur)
            cur = ""
        else:
            cur += c
        i += 1
    parts.append(cur)
    return parts


def unescape(value):
    """`\\,` `\\|` `\\$` `\\\\` → the character."""
    return re.sub(r"\\(.)", r"\1", value)


def split_escaped(value, sep):
    """Split on `sep` not escaped, then unescape each piece."""
    return [unescape(p) for p in split_raw(value, sep)]


PREFIXES = ("eq", "ne", "gt", "lt", "ge", "le", "sa", "eb", "ap")


def prefixed(value):
    """'If no prefix is present, the prefix eq is assumed.'"""
    if len(value) > 2 and value[:2] in PREFIXES and not value[:2].isdigit():
        return value[:2], value[2:]
    return "eq", value


# --- ranges -----------------------------------------------------------------
# A range is (lo, hi), half-open [lo, hi); None on a side is unbounded.

def overlaps(a, b):
    """Two ranges share a moment. A zero-width range (an instant) is a point:
    inside [lo, hi) when lo <= p < hi; two points when equal."""
    def before(x, y):  # x's start is before y's end
        if x[0] is None or y[1] is None:
            return True
        return x[0] < y[1] or (x[0] == y[1] == y[0])
    return before(a, b) and before(b, a)


def contains(outer, inner):
    """'the range of the search value fully contains the range of the target value'"""
    if inner[0] is None or inner[1] is None:
        return False
    if inner[0] == inner[1]:
        # A point (an instant): inside [lo, hi) when lo <= p < hi, not at hi.
        return (outer[0] is None or outer[0] <= inner[0]) and (outer[1] is None or inner[0] < outer[1])
    return (outer[0] is None or outer[0] <= inner[0]) and (outer[1] is None or inner[1] <= outer[1])


def by_prefix(prefix, search, target, approx=None):
    """The prefix table's range column. `search` and `target` are ranges;
    `approx` the range ap takes (READINGS['ap'])."""
    below = (None, search[0])   # 'range below the value: Up to the specified value'
    above = (search[1], None)   # 'range above the value: The specified value and up'
    if prefix == "eq":
        return contains(search, target)
    if prefix == "ne":
        return not contains(search, target)
    if prefix == "gt":
        return overlaps(above, target)
    if prefix == "lt":
        return overlaps(below, target)
    if prefix == "ge":
        # 'ge — the range above the search value intersects (i.e. overlaps)
        # with the range of the target value, or the range of the search
        # value fully contains the range of the target value': a target that
        # starts before the search range and ends inside it is neither.
        # Where the range above starts: READINGS['date-above-below'].
        return overlaps(above, target) or contains(search, target)
    if prefix == "le":
        return overlaps(below, target) or contains(search, target)
    if prefix == "sa":
        # 'the range of the search value does not overlap with the range of the
        # target value, and the range above the search value contains the range
        # of the target value'
        return not overlaps(search, target) and contains_open(above, target)
    if prefix == "eb":
        return not overlaps(search, target) and contains_open(below, target)
    if prefix == "ap":
        return overlaps(approx or search, target)
    raise ValueError(prefix)


def contains_open(outer, inner):
    """Containment where an unbounded side of `inner` is inside an unbounded
    side of `outer` ('a missing lower boundary is \"less than\" any actual date')."""
    lo_ok = outer[0] is None or (inner[0] is not None and outer[0] <= inner[0])
    hi_ok = outer[1] is None or (inner[1] is not None and inner[1] <= outer[1])
    return lo_ok and hi_ok


# --- number -----------------------------------------------------------------

def number_range(text):
    """'The number of significant digits of the implicit range is the number of
    digits specified in the search parameter value': half a unit of the last
    digit written on either side (READINGS['number-1e2'])."""
    d = Decimal(text)
    half = Decimal(5) * Decimal(10) ** (d.as_tuple().exponent - 1)
    return d - half, d + half


def number_matches(search_value, target):
    """`target`: a stored decimal, a point (READINGS['number-target'])."""
    prefix, text = prefixed(unescape(search_value))
    v = Decimal(text)
    t = Decimal(str(target))
    if prefix in ("gt", "lt", "ge", "le", "sa", "eb"):
        # READINGS['number-comparison']: the search value as a point.
        return {"gt": t > v, "lt": t < v, "ge": t >= v, "le": t <= v, "sa": t > v, "eb": t < v}[prefix]
    lo, hi = number_range(text)
    if prefix == "ap":
        tenth = abs(v) / 10
        lo, hi = min(lo, v - tenth), max(hi, v + tenth)
        return lo <= t <= hi
    inside = lo <= t < hi
    return inside if prefix == "eq" else not inside


# --- date -------------------------------------------------------------------

DATE_RE = re.compile(
    r"^(\d{4})(?:-(\d{2})(?:-(\d{2})(?:T(\d{2}):(\d{2})(?::(\d{2})(?:\.(\d+))?)?"
    r"(Z|[+-]\d{2}:\d{2})?)?)?)?$")
EPOCH = datetime.datetime(1970, 1, 1)


def _micros(dt):
    return (dt - EPOCH) // datetime.timedelta(microseconds=1)


def date_range(text, as_written=False, instant=False):
    """The range of a date, dateTime or instant, in microseconds: 'The limits
    implied by the precision of the value' — a year, a month, a day, a minute,
    a second, or the fraction written (`.5` a tenth of a second). An instant
    'is considered a fixed point in time with an interval smaller than the
    precision of the system, i.e. an interval with an effective width of 0'.
    With an offset: a point in time (UTC), unless `as_written`, where the
    offset is dropped (READINGS['date-zone']). Without one: as written, read
    as UTC."""
    m = DATE_RE.match(text)
    if not m:
        raise ValueError(f"not a date: {text}")
    y, mo, d, hh, mm, ss, frac, zone = m.groups()
    y = int(y)
    if mo is None:
        lo, hi = datetime.datetime(y, 1, 1), datetime.datetime(y + 1, 1, 1)
    elif d is None:
        mo = int(mo)
        lo = datetime.datetime(y, mo, 1)
        hi = datetime.datetime(y + mo // 12, mo % 12 + 1, 1)
    elif hh is None:
        lo = datetime.datetime(y, int(mo), int(d))
        hi = lo + datetime.timedelta(days=1)
    else:
        lo = datetime.datetime(y, int(mo), int(d), int(hh), int(mm), int(ss or 0))
        if ss is None:
            width = datetime.timedelta(minutes=1)
        elif frac is None:
            width = datetime.timedelta(seconds=1)
        else:
            lo += datetime.timedelta(microseconds=int(frac[:6].ljust(6, "0")))
            width = datetime.timedelta(microseconds=10 ** max(0, 6 - len(frac)))
        hi = lo + width
        if zone and zone != "Z" and not as_written:
            sign = 1 if zone[0] == "+" else -1
            off = datetime.timedelta(hours=int(zone[1:3]), minutes=int(zone[4:6])) * sign
            lo, hi = lo - off, hi - off
    lo, hi = _micros(lo), _micros(hi)
    if instant:
        hi = lo
    return lo, hi


def has_zone(text):
    return "T" in text and (text.endswith("Z") or bool(re.search(r"[+-]\d{2}:\d{2}$", text)))


def target_range(target, as_written):
    """A target: ('date' | 'dateTime' | 'instant', text) or ('Period', start,
    end), either side None when missing ('Implicitly, a missing lower boundary is
    \"less than\" any actual date. A missing upper boundary is \"greater than\"
    any actual date.')."""
    if target[0] == "Period":
        start, end = target[1], target[2]
        if start and end:
            # In order in time, its limits can be out of order as written
            # (two zones: 2022-01-01T08:00+09:00 to 2021-12-31T23:30-05:00):
            # then the span of both (READINGS['date-zone']), not an inverted range.
            a, b = date_range(start, as_written), date_range(end, as_written)
            return (a[0], b[1]) if a[0] <= b[1] else (min(a[0], b[0]), max(a[1], b[1]))
        return (date_range(start, as_written)[0] if start else None,
                date_range(end, as_written)[1] if end else None)
    return date_range(target[1], as_written, instant=target[0] == "instant")


def timing_period(timing):
    """A Timing as a date: 'the specified scheduling details are ignored and
    only the outer limits matter' — from the earliest of its events and its
    bounds' start to the latest of its events and its bounds' end; a bounds
    Period missing a side leaves it open. ('Period', start, end), or None for
    a Timing with no events and no boundsPeriod: bounds as a Duration or Range
    are relative, no outer limit in time."""
    events = [e for e in timing.get("event", []) if isinstance(e, str)]
    bounds = timing.get("repeat", {}).get("boundsPeriod")
    if not events and bounds is None:
        return None
    lows, highs = list(events), list(events)
    open_lo = open_hi = False
    if bounds is not None:
        open_lo, open_hi = not bounds.get("start"), not bounds.get("end")
        if bounds.get("start"):
            lows.append(bounds["start"])
        if bounds.get("end"):
            highs.append(bounds["end"])
    start = None if open_lo else min(lows, key=lambda v: date_range(v)[0], default=None)
    end = None if open_hi else max(highs, key=lambda v: date_range(v)[1], default=None)
    return ("Period", start, end)


def date_matches(search_value, target):
    prefix, text = prefixed(unescape(search_value))
    as_written = not has_zone(text)
    search = date_range(text, as_written)
    return by_prefix(prefix, search, target_range(target, as_written))


# --- quantity ---------------------------------------------------------------

def quantity_unit_matches(search_value, target):
    """The unit part alone: system|code, ||code (the code or the unit), or none."""
    _, rest = prefixed(search_value)
    parts = split_escaped(rest, "|")  # one alternative, escapes still in it
    system, code = (parts + ["", ""])[1:3]
    if system:
        return target.get("system") == system and (not code or target.get("code") == code)
    if code:
        return code in (target.get("code"), target.get("unit"))
    return True


def quantity_matches(search_value, target):
    """'[parameter]=[prefix][number]|[system]|[code] matches a quantity with the
    given unit': the number as a number search; 'GET
    [base]/Observation?value-quantity=5.4||mg — ... where the unit - either the
    code (code) or the stated human unit (unit) are \"mg\"'; with neither,
    'irrespective of the unit'. `target`: {value, system, code, unit}."""
    prefix, rest = prefixed(search_value)
    number = split_escaped(rest, "|")[0]
    return number_matches(prefix + number, target["value"]) and quantity_unit_matches(search_value, target)


# --- string -----------------------------------------------------------------

def fold(s):
    """'insensitive to casing and included combining characters, like accents
    or other diacritical marks. Punctuation and non-significant whitespace
    (e.g. repeated space characters, tab vs space) should also be ignored.'
    (READINGS['string-case'], ['string-punctuation'])."""
    s = "".join(c for c in unicodedata.normalize("NFD", s) if not unicodedata.combining(c))
    s = s.casefold()
    s = "".join(c for c in s if not unicodedata.category(c).startswith("P"))
    return " ".join(s.split())


def string_matches(search_value, target, modifier=None):
    """'By default, a field matches a string query if the value of the field
    equals or starts with the supplied parameter value, after both have been
    normalized by case and combining characters.' ':contains ... anywhere';
    ':exact ... the entire supplied parameter, including casing and accents.'"""
    value = unescape(search_value)
    if modifier == "exact":
        return target == value
    if modifier == "contains":
        return fold(value) in fold(target)
    return fold(target).startswith(fold(value))


# --- a resource -------------------------------------------------------------

MATCHERS = {"number": number_matches, "date": date_matches, "quantity": quantity_matches, "string": string_matches}


def resource_matches(kind, search_value, targets, modifier=None):
    """A resource with several values: any of them matches, for every prefix
    (READINGS['ne-several']). Comma alternatives, of every kind: any.
    Each alternative keeps its escapes until its matcher's last split."""
    for alt in split_raw(search_value, ","):
        if kind == "string":
            if any(string_matches(alt, t, modifier) for t in targets):
                return True
            continue
        # Every prefix, ne too (READINGS['ne-several']): any value matching.
        if any(MATCHERS[kind](alt, t) for t in targets):
            return True
    return False


# --- search.html's own examples ---------------------------------------------

def selftest():
    failures = []

    def check(what, got, want):
        if got != want:
            failures.append(f"{what}: got {got}, want {want}")

    D = Decimal
    # number: 'Examples' (3.1.1.4.6), as written.
    check("100 is [99.5 ... 100.5)", number_range("100"), (D("99.5"), D("100.5")))
    check("100.00 is [99.995 ... 100.005)", number_range("100.00"), (D("99.995"), D("100.005")))
    # '[parameter]=1e2 ... [95 ... 105)': not taken (READINGS['number-1e2']).
    check("1e2 by the rule", number_range("1e2"), (D("50"), D("150")))
    check("100 and 1.00e2 ... three", number_range("1.00e2"), number_range("100"))
    for target, want in ((99.5, True), (100.4999, True), (100.5, False), (99.4999, False)):
        check(f"100 eq {target}", number_matches("100", target), want)
        check(f"100 ne {target}", number_matches("ne100", target), not want)
    check("lt100: less than exactly 100", (number_matches("lt100", 99.99), number_matches("lt100", 100)), (True, False))
    check("le100", (number_matches("le100", 100), number_matches("le100", 100.01)), (True, False))
    check("gt100: greater than exactly 100", (number_matches("gt100", 100.01), number_matches("gt100", 100)), (True, False))
    check("ge100", (number_matches("ge100", 100), number_matches("ge100", 99.99)), (True, False))
    check("probability=gt0.8 is gt8e-1", [number_matches(p, 0.81) for p in ("gt0.8", "gt8e-1")], [True, True])
    # 'a simple integer ... searching is based on exact matches', '... non-zero
    # digits after a decimal point, there cannot be any matches'.
    check("dose-number=2", [number_matches("2", n) for n in (1, 2, 3)], [False, True, False])
    check("2.5 against integers", [number_matches("2.5", n) for n in (2, 3)], [False, False])

    # date: 'The use of the prefixes' (3.1.1.4.7), as written (no zone: as written).
    dt = lambda v: ("dateTime", v)  # noqa: E731
    check("eq2013-01-14 / 2013-01-14T00:00", date_matches("eq2013-01-14", dt("2013-01-14T00:00")), True)
    check("eq2013-01-14 / 2013-01-14T10:00", date_matches("eq2013-01-14", dt("2013-01-14T10:00")), True)
    check("eq2013-01-14 / 2013-01-15T00:00", date_matches("eq2013-01-14", dt("2013-01-15T00:00")), False)
    check("ne2013-01-14 / 2013-01-15T00:00", date_matches("ne2013-01-14", dt("2013-01-15T00:00")), True)
    check("ne2013-01-14 / 2013-01-14T00:00", date_matches("ne2013-01-14", dt("2013-01-14T00:00")), False)
    check("ne2013-01-14 / 2013-01-14T10:00", date_matches("ne2013-01-14", dt("2013-01-14T10:00")), False)
    check("lt2013-01-14T10:00 / 2013-01-14", date_matches("lt2013-01-14T10:00", ("date", "2013-01-14")), True)
    check("gt2013-01-14T10:00 / 2013-01-14", date_matches("gt2013-01-14T10:00", ("date", "2013-01-14")), True)
    from_jan21 = ("Period", "2013-01-21", None)
    from_mar15 = ("Period", "2013-03-15", None)
    to_jan21 = ("Period", None, "2013-01-21")
    check("ge2013-03-14 / from 21-Jan", date_matches("ge2013-03-14", from_jan21), True)
    check("le2013-03-14 / from 21-Jan", date_matches("le2013-03-14", from_jan21), True)
    check("sa2013-03-14 / from 15-Mar", date_matches("sa2013-03-14", from_mar15), True)
    check("sa2013-03-14 / from 21-Jan", date_matches("sa2013-03-14", from_jan21), False)
    check("sa2013-03-14 / to 21-Jan", date_matches("sa2013-03-14", to_jan21), False)
    check("eb2013-03-14 / from 15-Mar", date_matches("eb2013-03-14", from_mar15), False)
    check("eb2013-03-14 / from 21-Jan", date_matches("eb2013-03-14", from_jan21), False)
    check("eb2013-03-14 / to 21-Jan", date_matches("eb2013-03-14", to_jan21), True)
    check("ap2013-03-14 / 14-Mar", date_matches("ap2013-03-14", ("date", "2013-03-14")), True)
    check("ap2013-03-14 / 15-Jun 2015", date_matches("ap2013-03-14", ("date", "2015-06-15")), False)
    # '21-Jan 2013 is not included because that is near 14-Mar 2013' (sic):
    # by the overlap reading (READINGS['ap']) it is not included either.
    check("ap2013-03-14 / 21-Jan", date_matches("ap2013-03-14", ("date", "2013-01-21")), False)
    # 'Other notes': 2000 is [2000-01-01T00:00, 2000-12-31T23:59]; 2000-04 [.., 2000-04-30T23:59].
    check("2000", date_range("2000"), (date_range("2000-01-01T00:00")[0], date_range("2001-01-01")[0]))
    check("2000-04", date_range("2000-04"), (date_range("2000-04-01")[0], date_range("2000-05-01")[0]))
    check("2000-12", date_range("2000-12")[1], date_range("2001-01-01")[0])
    # 'the date 2013-01-10 specifies all the time from 00:00 on 10-Jan 2013 to
    # immediately before 00:00 on 11-Jan 2013'
    check("2013-01-10", date_range("2013-01-10"), (date_range("2013-01-10T00:00")[0], date_range("2013-01-11T00:00")[0]))
    # 'a schedule that specifies every second day between 31-Jan 2013 and
    # 24-Mar 2013 includes 1-Feb 2013': a Timing by its outer limits.
    check("Timing outer limits", date_matches("eq2013-02-01", ("Period", "2013-01-31", "2013-03-24")), False)
    check("Timing outer limits, overlap", date_matches("ap2013-02-01", ("Period", "2013-01-31", "2013-03-24")), True)
    check("Timing read as its outer limits", timing_period({"event": ["2013-03-24", "2013-01-31"]}), ("Period", "2013-01-31", "2013-03-24"))
    # READINGS['ap']: closed on a number, where eq's range is half-open.
    check("ap0 / 0.5", (number_matches("ap0", "0.5"), number_matches("eq0", "0.5")), (True, False))
    # An instant: width 0.
    check("instant", date_range("2013-01-14T10:00:00Z", instant=True), (date_range("2013-01-14T10:00:00Z")[0],) * 2)
    check("eq a second / instant", date_matches("eq2013-01-14T10:00:00Z", ("instant", "2013-01-14T10:00:00.5Z")), True)
    # An instant at the end of the search range is outside it ([09:59:59, 10:00:00)).
    check("eq the second before / instant", date_matches("eq2013-01-14T09:59:59Z", ("instant", "2013-01-14T10:00:00Z")), False)
    check("le the second before / instant", date_matches("le2013-01-14T09:59:59Z", ("instant", "2013-01-14T10:00:00Z")), False)
    check("fraction's precision", date_range("2013-01-14T10:00:00.5Z")[1] - date_range("2013-01-14T10:00:00.5Z")[0], 100_000)
    # READINGS['date-zone'] (decision 3).
    jp = dt("2026-01-01T08:00:00+09:00")
    check("as written: date=2026-01-01", date_matches("2026-01-01", jp), True)
    check("as written: date=2025-12-31", date_matches("2025-12-31", jp), False)
    check("in time: date=2025-12-31T23:00:00Z", date_matches("2025-12-31T23:00:00Z", jp), True)
    check("a date against a zone: UTC day", date_matches("lt1931-01-01T08:00:00+09:00", ("date", "1931-01-01")), False)
    check("a date against a zone: UTC day", date_matches("lt1931-01-01T10:00:00+09:00", ("date", "1931-01-01")), True)
    # In order in time, out of order as written: the span of both as written.
    two_zones = ("Period", "2022-01-01T08:00:00+09:00", "2021-12-31T23:30:00-05:00")
    check("two zones, as written: not eq a day", date_matches("eq2022-01-01", two_zones), False)
    check("two zones, as written: ap", date_matches("ap2022-01-01", two_zones), True)
    check("two zones, as written: within 2021-12-31..2022-01-01", date_matches("ge2021-12-31", two_zones), True)
    # ge/le by the prefix table (the sentence decides; with READINGS['date-above-below']).
    across = ("Period", "2013-03-13T20:00:00Z", "2013-03-14T02:00:00Z")
    check("ge: starts before, ends inside", date_matches("ge2013-03-14", across), False)
    check("le: starts before, ends inside", date_matches("le2013-03-14", across), True)
    # Overlap at the edges: half-open, a point at an end is outside.
    check("[1,2) and [2,3)", overlaps((1, 2), (2, 3)), False)
    check("point 2 in [1,3)", (overlaps((2, 2), (1, 3)), overlaps((3, 3), (1, 3)), overlaps((1, 1), (1, 3))), (True, False, True))
    check("open sides", (overlaps((None, 5), (4, None)), overlaps((None, 5), (5, None))), (True, False))

    # quantity: 'Example searches' (3.1.1.4.11).
    mg = {"value": 5.4, "system": "http://unitsofmeasure.org", "code": "mg", "unit": "mg"}
    check("5.4|ucum|mg", quantity_matches("5.4|http://unitsofmeasure.org|mg", mg), True)
    check("5.4 is +/-0.05", [quantity_matches("5.4", dict(mg, value=v)) for v in (5.35, 5.4499, 5.45)], [True, True, False])
    check("5.40e-3|ucum|g: 0.0054(+/-0.000005)", number_range("5.40e-3"), (D("0.005395"), D("0.005405")))
    check("5.4||mg (code)", quantity_matches("5.4||mg", mg), True)
    check("5.4||mg (unit)", quantity_matches("5.4||mg", {"value": 5.4, "unit": "mg"}), True)
    check("5.4 irrespective of the unit", quantity_matches("5.4", {"value": 5.4, "code": "kg"}), True)
    check("le5.4|ucum|mg", quantity_matches("le5.4|http://unitsofmeasure.org|mg", dict(mg, value=5.4)), True)
    check("ap5.4|ucum|mg (within 10%)", quantity_matches("ap5.4|http://unitsofmeasure.org|mg", dict(mg, value=5.9)), True)
    # READINGS['ne-several']: any value not equal, among the values of the unit.
    kg = dict(mg, code="kg", unit="kg")
    check("ne 5.4 mg / 5.4 kg (no mg)", resource_matches("quantity", "ne5.4|http://unitsofmeasure.org|mg", [kg]), False)
    check("ne 5.4 mg / 6 mg", resource_matches("quantity", "ne5.4|http://unitsofmeasure.org|mg", [dict(mg, value=6)]), True)
    check("ne 5.4 mg / 6 mg and 5.4 kg", resource_matches("quantity", "ne5.4|http://unitsofmeasure.org|mg", [dict(mg, value=6), kg]), True)
    check("ne 5.4 mg / 6 mg and 5.4 mg", resource_matches("quantity", "ne5.4|http://unitsofmeasure.org|mg", [dict(mg, value=6), mg]), True)
    check("ne 5.4 mg / 5.4 mg only", resource_matches("quantity", "ne5.4|http://unitsofmeasure.org|mg", [mg]), False)
    check("ne0.8 / 0.8 and 0.3", resource_matches("number", "ne0.8", ["0.8", "0.3"]), True)
    check("ne0.8 / 0.8", resource_matches("number", "ne0.8", ["0.8"]), False)
    check("ne0.8 / none", resource_matches("number", "ne0.8", []), False)

    # string (3.1.1.4.8).
    check("given=eve", [string_matches("eve", g) for g in ("Eve", "Evelyn", "Severine")], [True, True, False])
    check("given:contains=eve", [string_matches("eve", g, "contains") for g in ("Eve", "Evelyn", "Severine")], [True, True, True])
    check("given:exact=Eve", [string_matches("Eve", g, "exact") for g in ("Eve", "eve", "EVE")], [True, False, False])
    check("accents", string_matches("muller", "Müller"), True)

    # escapes (3.1.1.4.19).
    check("a,b", split_escaped("a,b", ","), ["a", "b"])
    check("a\\,b", split_escaped("a\\,b", ","), ["a,b"])
    check("xx\\\\xx", split_escaped("xx\\\\xx", ","), ["xx\\xx"])
    # search.html's own: 'GET [base]/ValueSet?url=http://acme.org/fhir/ValueSet/123,
    # http://acme.org/fhir/ValueSet/124\\,125' — two urls, the second with a comma.
    check("ValueSet url, escaped comma", split_escaped("http://acme.org/fhir/ValueSet/123,http://acme.org/fhir/ValueSet/124\\,125", ","),
          ["http://acme.org/fhir/ValueSet/123", "http://acme.org/fhir/ValueSet/124,125"])
    # A string's alternatives and escapes; a quantity's escaped system and code,
    # unescaped once.
    check("string a,b is a or b", resource_matches("string", "smith,jones", ["Jones"]), True)
    check("string exact with an escaped comma", resource_matches("string", "Smith\\,Jr", ["Smith,Jr"], "exact"), True)
    check("quantity system with |", resource_matches("quantity", "5.4|urn:a\\|b|mg", [{"value": 5.4, "system": "urn:a|b", "code": "mg"}]), True)
    check("quantity code with \\", resource_matches("quantity", "5.4|urn:x|m\\\\g", [{"value": 5.4, "system": "urn:x", "code": "m\\g"}]), True)

    for f in failures:
        print("FAIL", f)
    print(f"{len(failures)} failures")
    return 1 if failures else 0


if __name__ == "__main__":
    if sys.argv[1:] == ["selftest"]:
        sys.exit(selftest())
    print(__doc__)
    sys.exit(2)
