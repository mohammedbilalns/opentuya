-- Migration 001: baseline schema from docs/db.md.
-- Connection PRAGMAs (foreign_keys, journal_mode, busy_timeout), transaction
-- framing, foreign_key_check, and user_version are managed by the runner.

CREATE TABLE users (
  id TEXT PRIMARY KEY, name TEXT NOT NULL,
  issuer TEXT NOT NULL, subject TEXT NOT NULL,
  UNIQUE (issuer, subject)
) STRICT;

CREATE TABLE accounts (
  id TEXT PRIMARY KEY, provider TEXT NOT NULL, region TEXT NOT NULL,
  upstream_uid TEXT NOT NULL, credential_ref TEXT NOT NULL,
  UNIQUE (provider, region, upstream_uid)
) STRICT;

CREATE TABLE homes (
  id TEXT PRIMARY KEY, name TEXT NOT NULL, timezone TEXT NOT NULL,
  owner_id TEXT NOT NULL REFERENCES users(id),
  account_id TEXT REFERENCES accounts(id), upstream_home_id TEXT,
  CHECK ((account_id IS NULL) = (upstream_home_id IS NULL)),
  UNIQUE (account_id, upstream_home_id)
) STRICT;

CREATE TABLE members (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  user_id TEXT NOT NULL REFERENCES users(id),
  role TEXT NOT NULL CHECK (role IN ('admin','member','guest')),
  expires_ms INTEGER, PRIMARY KEY (home_id, user_id)
) STRICT;

CREATE TABLE rooms (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  id TEXT NOT NULL, name TEXT NOT NULL,
  PRIMARY KEY (home_id, id), UNIQUE (home_id, name)
) STRICT;

CREATE TABLE devices (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  id TEXT NOT NULL, vendor_id TEXT NOT NULL, name TEXT NOT NULL,
  product_id TEXT, protocol TEXT, profile_version TEXT, host_hint TEXT,
  key_ref TEXT, last_seen_ms INTEGER,
  PRIMARY KEY (home_id, id), UNIQUE (home_id, vendor_id)
) STRICT;

CREATE TABLE channels (
  home_id TEXT NOT NULL, id TEXT NOT NULL, device_id TEXT NOT NULL,
  room_id TEXT, name TEXT NOT NULL, kind TEXT NOT NULL,
  lan_dp INTEGER CHECK (lan_dp > 0), cloud_code TEXT,
  lan_verified INTEGER NOT NULL DEFAULT 0 CHECK (lan_verified IN (0,1)),
  cloud_verified INTEGER NOT NULL DEFAULT 0 CHECK (cloud_verified IN (0,1)),
  CHECK (lan_verified = 0 OR lan_dp IS NOT NULL),
  CHECK (cloud_verified = 0 OR cloud_code IS NOT NULL),
  PRIMARY KEY (home_id, id),
  UNIQUE (home_id, device_id, lan_dp),
  UNIQUE (home_id, device_id, cloud_code),
  FOREIGN KEY (home_id, device_id) REFERENCES devices(home_id, id) ON DELETE CASCADE,
  FOREIGN KEY (home_id, room_id) REFERENCES rooms(home_id, id)
) STRICT;

CREATE TABLE observations (
  home_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  value_json TEXT NOT NULL CHECK (json_valid(value_json)),
  source TEXT NOT NULL CHECK (source IN ('lan','cloud')),
  revision INTEGER NOT NULL CHECK (revision > 0), observed_ms INTEGER NOT NULL,
  PRIMARY KEY (home_id, channel_id),
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE channel_groups (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  id TEXT NOT NULL, name TEXT NOT NULL,
  PRIMARY KEY (home_id, id), UNIQUE (home_id, name)
) STRICT;

CREATE TABLE group_channels (
  home_id TEXT NOT NULL, group_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  PRIMARY KEY (home_id, group_id, channel_id),
  FOREIGN KEY (home_id, group_id) REFERENCES channel_groups(home_id, id) ON DELETE CASCADE,
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE grants (
  home_id TEXT NOT NULL, user_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  access TEXT NOT NULL CHECK (access IN ('view','control')),
  PRIMARY KEY (home_id, user_id, channel_id),
  FOREIGN KEY (home_id, user_id) REFERENCES members(home_id, user_id) ON DELETE CASCADE,
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE invitations (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  id TEXT NOT NULL, issuer_id TEXT NOT NULL REFERENCES users(id),
  role TEXT NOT NULL CHECK (role IN ('admin','member','guest')),
  token_digest BLOB NOT NULL UNIQUE, expires_ms INTEGER NOT NULL,
  used_ms INTEGER, revoked_ms INTEGER, PRIMARY KEY (home_id, id)
) STRICT;

CREATE TABLE invitation_grants (
  home_id TEXT NOT NULL, invitation_id TEXT NOT NULL, channel_id TEXT NOT NULL,
  access TEXT NOT NULL CHECK (access IN ('view','control')),
  PRIMARY KEY (home_id, invitation_id, channel_id),
  FOREIGN KEY (home_id, invitation_id) REFERENCES invitations(home_id, id) ON DELETE CASCADE,
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE sessions (
  token_digest BLOB PRIMARY KEY, user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
  expires_ms INTEGER NOT NULL, revoked_ms INTEGER
) STRICT;

CREATE TABLE commands (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  actor_id TEXT NOT NULL REFERENCES users(id), request_id TEXT NOT NULL,
  channel_id TEXT NOT NULL, group_request_id TEXT, expected_revision INTEGER,
  desired_json TEXT NOT NULL CHECK (json_valid(desired_json)),
  status TEXT NOT NULL CHECK (status IN ('pending','confirmed','failed','unknown','cancelled')),
  created_ms INTEGER NOT NULL, finished_ms INTEGER,
  PRIMARY KEY (home_id, actor_id, request_id),
  FOREIGN KEY (home_id, channel_id) REFERENCES channels(home_id, id) ON DELETE CASCADE
) STRICT;

CREATE TABLE audit_events (
  seq INTEGER PRIMARY KEY, home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  actor_id TEXT, action TEXT NOT NULL, target_id TEXT, outcome TEXT NOT NULL,
  created_ms INTEGER NOT NULL
) STRICT;

CREATE INDEX member_homes ON members(user_id, home_id);
CREATE INDEX channel_rooms ON channels(home_id, room_id);
CREATE INDEX pending_commands ON commands(home_id, created_ms) WHERE status = 'pending';
CREATE INDEX audit_history ON audit_events(home_id, created_ms DESC, seq DESC);
CREATE INDEX session_expiry ON sessions(expires_ms);
CREATE INDEX invite_expiry ON invitations(expires_ms);
