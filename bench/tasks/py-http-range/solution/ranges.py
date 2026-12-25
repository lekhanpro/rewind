"""Range requests for the download server."""

import re


class Unsatisfiable(Exception):
    """Answer with 416."""


def parse_range(header, size):
    """The part of a `size` byte file to send, as (start, stop), or None for all of it."""
    match = re.fullmatch(r"bytes=[ \t]*([0-9]*)-([0-9]*)[ \t]*", header, re.IGNORECASE)
    if not match or match.groups() == ("", ""):
        return None
    first, last = match.groups()
    if not first:
        start, stop = max(size - int(last), 0), size
    else:
        start, stop = int(first), size
        if last:
            if int(last) < start:
                return None
            stop = min(int(last) + 1, size)
    if start >= stop:
        raise Unsatisfiable(header)
    return start, stop


def content_range(start, stop, size):
    return f"bytes {start}-{stop - 1}/{size}"
