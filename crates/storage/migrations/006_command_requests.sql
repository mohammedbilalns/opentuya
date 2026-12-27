-- Deduplicate the IPC request independently of its individual channel commands.
CREATE TABLE command_requests (
  home_id TEXT NOT NULL REFERENCES homes(id) ON DELETE CASCADE,
  actor_id TEXT NOT NULL REFERENCES users(id), request_id TEXT NOT NULL,
  payload_json TEXT NOT NULL CHECK (json_valid(payload_json)),
  created_ms INTEGER NOT NULL, finished_ms INTEGER,
  PRIMARY KEY (home_id, actor_id, request_id)
) STRICT;

-- Keep the authorized expansion and outcomes even if a channel is later deleted.
CREATE TABLE command_request_targets (
  home_id TEXT NOT NULL, actor_id TEXT NOT NULL, request_id TEXT NOT NULL,
  channel_id TEXT NOT NULL, position INTEGER NOT NULL,
  result_json TEXT CHECK (json_valid(result_json)),
  PRIMARY KEY (home_id, actor_id, request_id, channel_id),
  UNIQUE (home_id, actor_id, request_id, position),
  FOREIGN KEY (home_id, actor_id, request_id)
    REFERENCES command_requests(home_id, actor_id, request_id) ON DELETE CASCADE
) STRICT;

CREATE INDEX request_expiry ON command_requests(finished_ms) WHERE finished_ms IS NOT NULL;
CREATE INDEX request_pending_targets ON command_request_targets(home_id, actor_id, request_id)
  WHERE result_json IS NULL;
CREATE INDEX command_expiry ON commands(finished_ms) WHERE finished_ms IS NOT NULL;
CREATE INDEX audit_expiry ON audit_events(created_ms);
