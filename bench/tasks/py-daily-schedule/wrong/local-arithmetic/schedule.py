from datetime import datetime, time, timedelta, timezone
from zoneinfo import ZoneInfo


def next_run(after, at, tz):
    zone = ZoneInfo(tz)
    local = after.astimezone(zone)
    run = datetime.combine(local.date(), at, zone)
    if run <= local:
        run = datetime.combine(local.date() + timedelta(days=1), at, zone)
    return run.astimezone(timezone.utc)


def day_bounds(day, tz):
    zone = ZoneInfo(tz)
    start = datetime.combine(day, time(), zone)
    end = datetime.combine(day + timedelta(days=1), time(), zone)
    return start.astimezone(timezone.utc), end.astimezone(timezone.utc)
