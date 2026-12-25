from datetime import datetime, time, timedelta, timezone
from zoneinfo import ZoneInfo


def next_run(after, at, tz):
    local = after.astimezone(ZoneInfo(tz))
    run = local.replace(hour=at.hour, minute=at.minute, second=at.second, microsecond=0)
    run = run.astimezone(timezone.utc)
    if run < after:
        run += timedelta(days=1)
    return run


def day_bounds(day, tz):
    start = datetime.combine(day, time(), ZoneInfo(tz)).astimezone(timezone.utc)
    return start, start + timedelta(hours=24)
