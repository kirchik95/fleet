CREATE TABLE IF NOT EXISTS usage(
    worker BLOB, at INTEGER, span INTEGER, n INTEGER,
    cpu REAL, nc INTEGER, ram REAL, nr INTEGER, disk REAL, nd INTEGER,
    idle INTEGER, traffic INTEGER, PRIMARY KEY(worker,at,span));
CREATE INDEX IF NOT EXISTS usage_time ON usage(at);
CREATE TABLE IF NOT EXISTS completed(
    worker BLOB, id TEXT, finished INTEGER, project TEXT, duration INTEGER, code INTEGER,
    PRIMARY KEY(worker,finished,id));
CREATE INDEX IF NOT EXISTS job_time ON completed(finished);
CREATE TABLE IF NOT EXISTS retention (hour INTEGER PRIMARY KEY);

-- Side tables keep existing v0.10.x installations readable without ALTER TABLE.
CREATE TABLE IF NOT EXISTS job_facts (
    worker BLOB NOT NULL, finished INTEGER NOT NULL, id TEXT NOT NULL,
    caller TEXT NOT NULL, kind TEXT NOT NULL, setup_s INTEGER,
    PRIMARY KEY (worker,finished,id)
);
CREATE INDEX IF NOT EXISTS facts_time ON job_facts(finished);

-- Empty worker keys are selection failures that cannot be assigned to a host.
CREATE TABLE IF NOT EXISTS launches (
    worker BLOB NOT NULL, at INTEGER NOT NULL, id TEXT, caller TEXT NOT NULL,
    outcome TEXT NOT NULL, pressure TEXT,
    select_ms INTEGER NOT NULL, wait_ms INTEGER NOT NULL, sync_ms INTEGER, submit_ms INTEGER
);
CREATE INDEX IF NOT EXISTS launch_time ON launches(at);
CREATE INDEX IF NOT EXISTS launch_worker ON launches(worker,at);

-- How the client chose the worker for a launch. A side table keeps the positional
-- INSERT of older writers into launches valid. A launch without a row is unknown.
CREATE TABLE IF NOT EXISTS launch_choices (
    worker BLOB NOT NULL, at INTEGER NOT NULL,
    choice TEXT NOT NULL CHECK (choice IN ('auto','named')),
    accepted INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS choice_worker ON launch_choices(worker,at);

-- Keep the positional INSERT into launches compatible with older clients.
-- Only accepted jobs have an ID. The total submit time is still in launches.
CREATE TABLE IF NOT EXISTS submit_details (
    worker BLOB NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('agent','script','mixed')),
    ssh_ms INTEGER NOT NULL, request_bytes INTEGER NOT NULL, after_sync_ms INTEGER,
    PRIMARY KEY (worker,id,at)
);
CREATE INDEX IF NOT EXISTS submit_time ON submit_details(at);

CREATE TABLE IF NOT EXISTS downloads (
    worker BLOB NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL,
    elapsed_ms INTEGER NOT NULL, bytes INTEGER NOT NULL,
    PRIMARY KEY (worker,id)
);
CREATE INDEX IF NOT EXISTS download_time ON downloads(at);

CREATE TABLE IF NOT EXISTS capacity (
    worker BLOB NOT NULL, minute INTEGER NOT NULL,
    idle INTEGER NOT NULL, full INTEGER NOT NULL, peak INTEGER NOT NULL,
    PRIMARY KEY(worker,minute)
);
CREATE INDEX IF NOT EXISTS capacity_time ON capacity(minute);

-- A missing observation is distinct from a job known to have no reservations.
-- Older writers can keep using their positional INSERTs into completed and job_facts.
CREATE TABLE IF NOT EXISTS job_reservations (
    worker BLOB NOT NULL, finished INTEGER NOT NULL, id TEXT NOT NULL,
    reservation TEXT NOT NULL CHECK (reservation IN ('none','exclusive','resource')),
    PRIMARY KEY (worker,finished,id)
);
CREATE INDEX IF NOT EXISTS reservation_time ON job_reservations(finished);

-- Each successful attachment is a request, even within the same second.
-- Older writers can still insert launches without reporting attachments.
CREATE TABLE IF NOT EXISTS joined_requests (
    worker BLOB NOT NULL, at INTEGER NOT NULL, id TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS joined_worker ON joined_requests(worker,at);

-- No command, arguments or project path. The estimate is the original JSON
-- snapshot; a NULL estimate still links this launch to the workload.
CREATE TABLE IF NOT EXISTS job_forecasts (
    worker BLOB NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL,
    workload BLOB NOT NULL CHECK(length(workload)=32), estimate TEXT,
    PRIMARY KEY (worker,id)
);
CREATE INDEX IF NOT EXISTS forecast_time ON job_forecasts(at);
CREATE INDEX IF NOT EXISTS forecast_workload ON job_forecasts(worker,workload,at);

-- Only the measured size, never rsync output or names of transferred files.
-- A zero means no file bytes, a missing row means unknown.
CREATE TABLE IF NOT EXISTS sync_payloads (
    worker BLOB NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL,
    bytes INTEGER NOT NULL CHECK(bytes>=0),
    PRIMARY KEY (worker,id,at)
);
CREATE INDEX IF NOT EXISTS sync_payload_time ON sync_payloads(at);

-- Two optional observations from the selection probe. No paths or image names.
-- Older writers can still insert a forecast with no observation.
CREATE TABLE IF NOT EXISTS forecast_cache (
    worker BLOB NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL,
    state INTEGER NOT NULL CHECK(state BETWEEN 1 AND 15),
    PRIMARY KEY (worker,id,at)
);
CREATE INDEX IF NOT EXISTS forecast_cache_time ON forecast_cache(at);

-- Only a result already seen on this client can precede its worker timestamp.
-- Preserve the raw completion key for older writers and repeated wait/pull.
CREATE TABLE IF NOT EXISTS result_receipts (
    worker BLOB NOT NULL, finished INTEGER NOT NULL, id TEXT NOT NULL,
    received INTEGER NOT NULL CHECK(received < finished),
    PRIMARY KEY (worker,finished,id)
);
CREATE INDEX IF NOT EXISTS receipt_time ON result_receipts(finished);
-- Older writers can claim the shared retention hour without cleaning receipts.
CREATE TABLE IF NOT EXISTS receipt_retention (hour INTEGER PRIMARY KEY);

-- Explicit choice for this exact indexed launch. Legacy launch_choices omits
-- the job ID and cannot distinguish an accepted recommendation from a name.
CREATE TABLE IF NOT EXISTS pick_markers (
    worker BLOB NOT NULL, id TEXT NOT NULL, at INTEGER NOT NULL,
    method TEXT NOT NULL CHECK(method IN ('auto','recommended')),
    PRIMARY KEY (worker,id)
);
CREATE INDEX IF NOT EXISTS pick_time ON pick_markers(at);
