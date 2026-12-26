-- Migration 004: home-scoped scenes, automations, triggers, conditions, actions, and runs.
-- Composite foreign keys enforce home isolation; occurrence_key guarantees idempotent runs.

CREATE TABLE automations (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  id TEXT NOT NULL,
  name TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('scene','rule')),
  creator_id TEXT NOT NULL REFERENCES users(id),
  enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0,1)),
  paused INTEGER NOT NULL DEFAULT 0 CHECK (paused IN (0,1)),
  cooldown_ms INTEGER NOT NULL DEFAULT 0 CHECK (cooldown_ms >= 0),
  max_chain_depth INTEGER NOT NULL DEFAULT 3 CHECK (max_chain_depth >= 1),
  skip_missed INTEGER NOT NULL DEFAULT 1 CHECK (skip_missed IN (0,1)),
  created_ms INTEGER NOT NULL,
  PRIMARY KEY (home_id, id),
  UNIQUE (home_id, name)
) STRICT;

CREATE TABLE triggers (
  home_id TEXT NOT NULL,
  id TEXT NOT NULL,
  automation_id TEXT NOT NULL,
  kind TEXT NOT NULL CHECK (kind IN ('manual','schedule','countdown','sensor','sunrise','sunset')),
  spec_json TEXT NOT NULL CHECK (json_valid(spec_json)),
  PRIMARY KEY (home_id, id),
  FOREIGN KEY (home_id, automation_id) REFERENCES automations(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE conditions (
  home_id TEXT NOT NULL,
  id TEXT NOT NULL,
  automation_id TEXT NOT NULL,
  channel_id TEXT NOT NULL,
  expected_json TEXT NOT NULL CHECK (json_valid(expected_json)),
  max_age_ms INTEGER NOT NULL CHECK (max_age_ms >= 0),
  PRIMARY KEY (home_id, id),
  FOREIGN KEY (home_id, automation_id) REFERENCES automations(home_id, id) ON DELETE CASCADE,
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE actions (
  home_id TEXT NOT NULL,
  automation_id TEXT NOT NULL,
  position INTEGER NOT NULL CHECK (position >= 0),
  channel_id TEXT NOT NULL,
  desired_json TEXT NOT NULL CHECK (json_valid(desired_json)),
  PRIMARY KEY (home_id, automation_id, position),
  FOREIGN KEY (home_id, automation_id) REFERENCES automations(home_id, id) ON DELETE CASCADE,
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE runs (
  home_id TEXT NOT NULL,
  id TEXT NOT NULL,
  automation_id TEXT NOT NULL,
  occurrence_key TEXT NOT NULL,
  dry_run INTEGER NOT NULL CHECK (dry_run IN (0,1)),
  chain_depth INTEGER NOT NULL CHECK (chain_depth >= 0),
  status TEXT NOT NULL CHECK (status IN ('succeeded','partial','failed','skipped','denied')),
  detail TEXT NOT NULL,
  results_json TEXT NOT NULL CHECK (json_valid(results_json)),
  started_ms INTEGER NOT NULL,
  finished_ms INTEGER NOT NULL,
  PRIMARY KEY (home_id, id),
  UNIQUE (home_id, automation_id, occurrence_key),
  FOREIGN KEY (home_id, automation_id) REFERENCES automations(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE INDEX automation_runs ON runs(home_id, automation_id, started_ms DESC);
