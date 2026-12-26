-- Migration 002: desktop favourites and per-user preferences.

CREATE TABLE favourites (
  home_id TEXT NOT NULL,
  user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  channel_id TEXT NOT NULL,
  sort_order INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (home_id, user_id, channel_id),
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE user_preferences (
  user_id TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
  theme TEXT NOT NULL DEFAULT 'system' CHECK (theme IN ('system','light','dark')),
  high_contrast INTEGER NOT NULL DEFAULT 0 CHECK (high_contrast IN (0,1)),
  last_home_id TEXT REFERENCES homes(id) ON DELETE SET NULL,
  updated_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX favourites_order ON favourites(home_id, user_id, sort_order, channel_id);
