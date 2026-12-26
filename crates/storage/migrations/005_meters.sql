-- Migration 005: optional verified meter samples and daily rollups.
-- Application layer admits samples only from verified meter channels with consistent units.

CREATE TABLE meter_samples (
  home_id TEXT NOT NULL,
  channel_id TEXT NOT NULL,
  sampled_ms INTEGER NOT NULL,
  value REAL NOT NULL,
  unit TEXT NOT NULL CHECK (length(trim(unit)) > 0),
  is_cumulative INTEGER NOT NULL CHECK (is_cumulative IN (0,1)),
  PRIMARY KEY (home_id, channel_id, sampled_ms),
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE daily_totals (
  home_id TEXT NOT NULL,
  channel_id TEXT NOT NULL,
  local_date TEXT NOT NULL,
  unit TEXT NOT NULL CHECK (length(trim(unit)) > 0),
  total REAL NOT NULL CHECK (total >= 0),
  sample_count INTEGER NOT NULL CHECK (sample_count >= 0),
  missing_gaps INTEGER NOT NULL CHECK (missing_gaps >= 0),
  counter_resets INTEGER NOT NULL CHECK (counter_resets >= 0),
  PRIMARY KEY (home_id, channel_id, local_date),
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;
