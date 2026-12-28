-- Times are UTC, in seconds since the Unix epoch.
CREATE TABLE devices (
    mac         TEXT    NOT NULL PRIMARY KEY,
    name        TEXT    NOT NULL,
    ip          TEXT,
    source      TEXT    NOT NULL CHECK (source IN ('dhcp', 'arp')),
    first_seen  INTEGER NOT NULL,
    last_seen   INTEGER NOT NULL,
    alert_state TEXT    NOT NULL CHECK (alert_state IN ('baseline', 'pending', 'sent'))
) STRICT;

-- Facts about the service itself, such as whether the first run is done.
CREATE TABLE state (
    key   TEXT NOT NULL PRIMARY KEY,
    value TEXT NOT NULL
) STRICT;
