-- Migration 003: optional cloud capability results, upstream members, and sync cursors.
-- Scoped strictly to authorized provider accounts; never grants local household rights.

CREATE TABLE account_capabilities (
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  capability TEXT NOT NULL CHECK (capability IN (
    'list_homes','read_state','control','list_members','add_member','edit_member','remove_member'
  )),
  status TEXT NOT NULL DEFAULT 'unavailable' CHECK (status IN (
    'supported','denied','untested','unavailable'
  )),
  detail TEXT,
  checked_ms INTEGER NOT NULL,
  PRIMARY KEY (account_id, capability)
) STRICT;

CREATE TABLE upstream_members (
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  upstream_home_id TEXT NOT NULL,
  upstream_member_id TEXT NOT NULL,
  display_name TEXT NOT NULL,
  role TEXT NOT NULL,
  synced_ms INTEGER NOT NULL,
  PRIMARY KEY (account_id, upstream_home_id, upstream_member_id)
) STRICT;

CREATE TABLE sync_cursors (
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  resource TEXT NOT NULL,
  cursor TEXT NOT NULL,
  updated_ms INTEGER NOT NULL,
  PRIMARY KEY (account_id, resource)
) STRICT;
