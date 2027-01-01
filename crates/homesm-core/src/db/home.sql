CREATE TABLE place (
       id TEXT PRIMARY KEY, name TEXT NOT NULL, type TEXT NOT NULL,
       parent TEXT REFERENCES place(id), ord INTEGER NOT NULL DEFAULT 0, icon TEXT);
CREATE TABLE token (
       id TEXT PRIMARY KEY, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
       kind TEXT NOT NULL, name TEXT NOT NULL, hash TEXT NOT NULL UNIQUE,
       rights TEXT NOT NULL, read_all INTEGER NOT NULL DEFAULT 0,
       created INTEGER NOT NULL, last_used INTEGER, expires INTEGER, home TEXT, pq INTEGER);
CREATE TABLE module (
       id TEXT PRIMARY KEY, enabled INTEGER NOT NULL, program TEXT,
       memory_mib INTEGER, added INTEGER NOT NULL);
CREATE TABLE device (
       id TEXT PRIMARY KEY, module TEXT NOT NULL, module_device TEXT NOT NULL,
       name TEXT NOT NULL, kind TEXT NOT NULL, kind_declared_by TEXT,
       place TEXT REFERENCES place(id) ON DELETE SET NULL,
       hidden INTEGER NOT NULL DEFAULT 0, added INTEGER NOT NULL,
       info TEXT NOT NULL, parts TEXT NOT NULL DEFAULT '{}', home TEXT NOT NULL DEFAULT 'p_home',
       UNIQUE (module, module_device));
CREATE TABLE value (
       id INTEGER PRIMARY KEY, device TEXT NOT NULL, part TEXT NOT NULL,
       capability TEXT NOT NULL, value TEXT NOT NULL,
       UNIQUE (device, part, capability, value));
CREATE TABLE notification (
       id TEXT PRIMARY KEY, person TEXT NOT NULL, at INTEGER NOT NULL,
       body TEXT NOT NULL, answered TEXT);
CREATE INDEX notification_by_person ON notification (person, at);
CREATE TABLE change (
       id INTEGER PRIMARY KEY, at INTEGER NOT NULL, by TEXT, what TEXT NOT NULL,
       subject TEXT, before TEXT, after TEXT, home TEXT);
CREATE TABLE marketplace_item (
        id TEXT NOT NULL, home TEXT NOT NULL, document TEXT NOT NULL,
        PRIMARY KEY (id, home));
CREATE TABLE person_picture (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
        type TEXT NOT NULL, bytes BLOB NOT NULL, at INTEGER NOT NULL);
CREATE TABLE screen_picture (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE, id TEXT NOT NULL,
        type TEXT NOT NULL, added INTEGER NOT NULL, bytes BLOB NOT NULL,
        PRIMARY KEY (home, id));
CREATE TABLE panel_photo (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE, id TEXT NOT NULL,
        type TEXT NOT NULL, added INTEGER NOT NULL, bytes BLOB NOT NULL,
        PRIMARY KEY (home, id));
CREATE TABLE page_draft (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE, id TEXT NOT NULL,
        connection TEXT NOT NULL, assistant TEXT NOT NULL, why TEXT NOT NULL,
        made INTEGER NOT NULL, changed INTEGER NOT NULL, document TEXT NOT NULL,
        PRIMARY KEY (home, person, id));
CREATE TABLE card (
        id TEXT PRIMARY KEY, document TEXT NOT NULL, html TEXT NOT NULL,
        sha256 TEXT NOT NULL, own INTEGER NOT NULL, at INTEGER NOT NULL);
CREATE TABLE shared_page (
        item TEXT PRIMARY KEY, document TEXT NOT NULL, at INTEGER NOT NULL);
CREATE TABLE floor_plan (
        place TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE,
        document TEXT NOT NULL, changed INTEGER NOT NULL);
CREATE TABLE helper (
        device TEXT PRIMARY KEY, settings TEXT NOT NULL, state TEXT);
CREATE TABLE list_item (
        id TEXT PRIMARY KEY, list TEXT NOT NULL, text TEXT NOT NULL, done INTEGER NOT NULL,
        due TEXT, added INTEGER NOT NULL, done_at INTEGER, added_by TEXT, done_by TEXT, position INTEGER NOT NULL DEFAULT 0, changed INTEGER NOT NULL DEFAULT 0, more TEXT);
CREATE TABLE calendar_event (
        id TEXT NOT NULL, calendar TEXT NOT NULL, title TEXT NOT NULL, starts TEXT NOT NULL,
        ends TEXT NOT NULL, repeat TEXT, skipped TEXT, notes TEXT, added INTEGER NOT NULL, zone TEXT, place TEXT, place_zone TEXT, place_point TEXT, end_zone TEXT, people TEXT, tags TEXT, colour TEXT, status TEXT, busy INTEGER NOT NULL DEFAULT 1, private INTEGER NOT NULL DEFAULT 0, reminders TEXT, repeat_skip TEXT, overrides TEXT, attendees TEXT, created INTEGER NOT NULL DEFAULT 0, changed INTEGER NOT NULL DEFAULT 0, created_by TEXT, sequence INTEGER NOT NULL DEFAULT 0, origin TEXT, copies TEXT, change INTEGER NOT NULL DEFAULT 0, icon TEXT, star INTEGER NOT NULL DEFAULT 0, lists TEXT,
        PRIMARY KEY (calendar, id));
CREATE TABLE calendar (
        device TEXT PRIMARY KEY, soon INTEGER NOT NULL, owner TEXT, people TEXT, every INTEGER, colour TEXT, levels TEXT, grants TEXT, mark TEXT, trusted INTEGER NOT NULL DEFAULT 0, edit INTEGER NOT NULL DEFAULT 0, shares TEXT, hidden_since INTEGER, changes INTEGER NOT NULL DEFAULT 0, tombstones_from INTEGER NOT NULL DEFAULT 0);
CREATE TABLE calendar_settings (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE channel_command (
        device TEXT NOT NULL REFERENCES device(id) ON DELETE CASCADE, command TEXT NOT NULL,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE, routine TEXT NOT NULL,
        PRIMARY KEY (device, command));
CREATE TABLE oauth_client (
        id TEXT PRIMARY KEY, kind TEXT NOT NULL, name TEXT NOT NULL, redirects TEXT NOT NULL,
        made INTEGER NOT NULL, used INTEGER NOT NULL, fresh INTEGER NOT NULL DEFAULT 0);
CREATE TABLE oauth_grant (
        token TEXT PRIMARY KEY REFERENCES token(id) ON DELETE CASCADE,
        client TEXT NOT NULL, client_host TEXT NOT NULL, resource TEXT NOT NULL,
        refresh TEXT NOT NULL, family TEXT NOT NULL, access_until INTEGER NOT NULL,
        made INTEGER NOT NULL, used INTEGER NOT NULL);
CREATE TABLE change_version (
        change INTEGER PRIMARY KEY, format INTEGER, bytes INTEGER NOT NULL,
        undoable INTEGER NOT NULL, undoes INTEGER);
CREATE INDEX change_version_undoes ON change_version (undoes)
        WHERE undoes IS NOT NULL;
CREATE TABLE person_channel (
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        device TEXT NOT NULL REFERENCES device(id) ON DELETE CASCADE,
        part TEXT NOT NULL, ord INTEGER NOT NULL, PRIMARY KEY (person, device, part));
CREATE TABLE second_step (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE,
        set_at INTEGER NOT NULL);
CREATE TABLE device_icon (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE, icon TEXT NOT NULL);
CREATE TABLE radio_place (
        module TEXT NOT NULL, network TEXT NOT NULL, radio TEXT NOT NULL,
        place TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        PRIMARY KEY (module, network, radio));
CREATE TABLE network_home (
        module TEXT NOT NULL, network TEXT NOT NULL, home TEXT NOT NULL,
        PRIMARY KEY (module, network, home));
CREATE TABLE device_part_map (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE, parts TEXT NOT NULL);
CREATE TABLE device_replacement (
        change INTEGER PRIMARY KEY,
        device TEXT NOT NULL REFERENCES device(id) ON DELETE CASCADE,
        at INTEGER NOT NULL, undone INTEGER NOT NULL DEFAULT 0, doc TEXT NOT NULL);
CREATE INDEX device_replacement_by_device ON device_replacement (device, change);
CREATE TABLE multihome (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE, since INTEGER NOT NULL);
CREATE TABLE home_link (
        id TEXT PRIMARY KEY, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        address TEXT NOT NULL, name TEXT NOT NULL, home TEXT NOT NULL, remote TEXT NOT NULL,
        added INTEGER NOT NULL, last_reached INTEGER);
CREATE TABLE person_presence (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        role TEXT NOT NULL, tracking INTEGER NOT NULL, tracking_off_by TEXT, share TEXT NOT NULL,
        leave_delay_ms INTEGER NOT NULL, sources TEXT NOT NULL, position TEXT, PRIMARY KEY (home, person));
CREATE TABLE household (
        home TEXT PRIMARY KEY, activity TEXT NOT NULL, holiday TEXT, holiday_from_calendars TEXT);
CREATE TABLE home_grant (
        id TEXT PRIMARY KEY, home TEXT NOT NULL, flat TEXT NOT NULL, place TEXT, device TEXT,
        parts TEXT, level TEXT NOT NULL, protected INTEGER NOT NULL, history INTEGER NOT NULL,
        added INTEGER NOT NULL);
CREATE TABLE invitation (
        id TEXT PRIMARY KEY, home TEXT NOT NULL, name TEXT NOT NULL, hash TEXT NOT NULL,
        made_by TEXT NOT NULL, made INTEGER NOT NULL, expires INTEGER NOT NULL);
CREATE TABLE device_fixture (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE, since INTEGER NOT NULL);
CREATE TABLE set_aside (
        home TEXT NOT NULL, type TEXT NOT NULL, id TEXT NOT NULL, enabled INTEGER NOT NULL,
        since INTEGER NOT NULL, PRIMARY KEY (home, type, id));
CREATE TABLE home_limit (
        home TEXT PRIMARY KEY, devices INTEGER NOT NULL, value_count INTEGER NOT NULL);
CREATE TABLE move_out (
        home TEXT PRIMARY KEY, at INTEGER NOT NULL, by TEXT NOT NULL, keep TEXT NOT NULL,
        made INTEGER NOT NULL);
CREATE TABLE device_waiting (
        device TEXT PRIMARY KEY REFERENCES device(id) ON DELETE CASCADE,
        since INTEGER NOT NULL, why TEXT NOT NULL);
CREATE TABLE home_time (
        home TEXT PRIMARY KEY, time_zone TEXT, location TEXT);
CREATE TABLE holiday_area (
        home TEXT NOT NULL, person TEXT NOT NULL, areas TEXT NOT NULL, kinds TEXT, school INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (home, person));
CREATE TABLE holiday_question (
        home TEXT NOT NULL, calendar TEXT NOT NULL, event TEXT NOT NULL, ask TEXT NOT NULL,
        first_day INTEGER NOT NULL, last_day INTEGER NOT NULL, cut INTEGER NOT NULL,
        notes TEXT NOT NULL, again INTEGER, no INTEGER NOT NULL, asked INTEGER NOT NULL,
        PRIMARY KEY (home, calendar, event));
CREATE TABLE quiet_hours (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE person_menu (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE, doc TEXT NOT NULL);
CREATE TABLE menu_preset (
        id TEXT PRIMARY KEY, home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, made INTEGER NOT NULL);
CREATE TABLE menu_given (
        preset TEXT NOT NULL REFERENCES menu_preset(id) ON DELETE CASCADE,
        person TEXT REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT REFERENCES person_group(id) ON DELETE CASCADE);
CREATE INDEX menu_given_by_preset ON menu_given (preset);
CREATE TABLE menu_everyone (
        home TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE, doc TEXT NOT NULL);
CREATE TABLE menu_person (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, PRIMARY KEY (home, person));
CREATE TABLE adaptive_lighting (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE room_lighting (
        place TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE,
        home TEXT NOT NULL, doc TEXT NOT NULL);
CREATE TABLE home_mode (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE panel (
        id TEXT PRIMARY KEY, home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, pin TEXT, made INTEGER NOT NULL);
CREATE TABLE screen_group (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT NOT NULL, PRIMARY KEY (home, person));
CREATE TABLE hunch_answer (
        home TEXT NOT NULL, key TEXT NOT NULL, answer TEXT NOT NULL, until INTEGER,
        at INTEGER NOT NULL, PRIMARY KEY (home, key)) WITHOUT ROWID;
CREATE TABLE energy_alert (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE calendar_href (
        calendar TEXT NOT NULL, name TEXT NOT NULL, event TEXT NOT NULL,
        PRIMARY KEY (calendar, name)) WITHOUT ROWID;
CREATE TABLE chat_home (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE chat_person (
        person TEXT PRIMARY KEY REFERENCES person(id) ON DELETE CASCADE, doc TEXT NOT NULL);
CREATE TABLE tariff (
        home TEXT NOT NULL, medium TEXT NOT NULL, valid_from TEXT NOT NULL, doc TEXT NOT NULL,
        PRIMARY KEY (home, medium, valid_from));
CREATE TABLE tariff_home (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE energy_forecast (
        home TEXT NOT NULL, day INTEGER NOT NULL, doc TEXT NOT NULL,
        PRIMARY KEY (home, day)) WITHOUT ROWID;
CREATE TABLE energy_hunt (
        home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE energy_budget (home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE energy_fix (
        home TEXT NOT NULL, id TEXT NOT NULL, doc TEXT NOT NULL, PRIMARY KEY (home, id)) WITHOUT ROWID;
CREATE TABLE energy_bill (
        home TEXT NOT NULL, id TEXT NOT NULL, doc TEXT NOT NULL, PRIMARY KEY (home, id)) WITHOUT ROWID;
CREATE TABLE energy_budget_alert (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        state TEXT, active INTEGER NOT NULL DEFAULT 1, PRIMARY KEY (home, person));
CREATE TABLE energy_digest (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        weekly INTEGER NOT NULL, monthly INTEGER NOT NULL, PRIMARY KEY (home, person));
CREATE TABLE energy_power_down (
        id TEXT PRIMARY KEY, home TEXT NOT NULL, ends INTEGER NOT NULL, doc TEXT NOT NULL);
CREATE TABLE "person" (
        id TEXT PRIMARY KEY, name TEXT NOT NULL, user TEXT UNIQUE,
        password_hash TEXT, rights TEXT NOT NULL, created INTEGER NOT NULL,
        colour TEXT, installation TEXT, kids_name TEXT, region TEXT);
CREATE TABLE "automation" (
        home TEXT NOT NULL, type TEXT NOT NULL, id TEXT NOT NULL, document TEXT NOT NULL,
        changed INTEGER NOT NULL, changed_by TEXT, PRIMARY KEY (home, type, id));
CREATE TABLE "automation_draft" (
        home TEXT NOT NULL, type TEXT NOT NULL, id TEXT NOT NULL, connection TEXT NOT NULL,
        assistant TEXT NOT NULL, person TEXT NOT NULL, why TEXT NOT NULL, made INTEGER NOT NULL,
        changed INTEGER NOT NULL, PRIMARY KEY (home, type, id));
CREATE TABLE "screen" (
        home TEXT NOT NULL, owner TEXT NOT NULL, document TEXT NOT NULL, changed INTEGER NOT NULL,
        PRIMARY KEY (home, owner));
CREATE TABLE home (
        id TEXT PRIMARY KEY REFERENCES place(id) ON DELETE CASCADE,
        kind TEXT NOT NULL, paused_by TEXT, paused_at INTEGER);
CREATE TABLE membership (
        home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        rights TEXT NOT NULL, since INTEGER NOT NULL, PRIMARY KEY (home, person));
CREATE INDEX membership_by_person ON membership (person);
CREATE TABLE person_group (
        id TEXT PRIMARY KEY, home TEXT NOT NULL REFERENCES place(id) ON DELETE CASCADE,
        preset TEXT, name TEXT, rights TEXT NOT NULL, role TEXT NOT NULL, made INTEGER NOT NULL, parent TEXT);
CREATE TABLE "group_member" (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        grp TEXT NOT NULL REFERENCES person_group(id) ON DELETE CASCADE,
        PRIMARY KEY (home, person, grp));
CREATE INDEX group_member_by_group ON group_member (grp);
CREATE TABLE list (
        device TEXT PRIMARY KEY, kind TEXT NOT NULL, is_default INTEGER NOT NULL DEFAULT 0, more TEXT);
CREATE TABLE list_remembered (
        list TEXT NOT NULL, key TEXT NOT NULL, text TEXT NOT NULL, section TEXT, quantity TEXT,
        uses INTEGER NOT NULL, last INTEGER NOT NULL, PRIMARY KEY (list, key));
CREATE TABLE zones (home TEXT PRIMARY KEY, doc TEXT NOT NULL);
CREATE TABLE calendar_place (
        home TEXT NOT NULL, calendar TEXT NOT NULL, key TEXT NOT NULL, text TEXT NOT NULL,
        point TEXT, zone TEXT, used INTEGER NOT NULL,
        PRIMARY KEY (home, calendar, key)) WITHOUT ROWID;
CREATE INDEX calendar_event_by_change ON calendar_event (calendar, change);
CREATE TABLE calendar_tombstone (
        calendar TEXT NOT NULL, id TEXT NOT NULL, change INTEGER NOT NULL, at INTEGER NOT NULL,
        PRIMARY KEY (calendar, id)) WITHOUT ROWID;
CREATE INDEX calendar_tombstone_by_change ON calendar_tombstone (calendar, change);
CREATE TABLE calendar_view (
        home TEXT NOT NULL, person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE,
        doc TEXT NOT NULL, changed INTEGER NOT NULL, PRIMARY KEY (home, person));
CREATE TABLE calendar_synced (
        calendar TEXT NOT NULL, event TEXT NOT NULL, people TEXT, colour TEXT,
        changed INTEGER NOT NULL, changed_by TEXT, place_point TEXT, place_zone TEXT, icon TEXT, star INTEGER NOT NULL DEFAULT 0, lists TEXT,
        PRIMARY KEY (calendar, event)) WITHOUT ROWID;
CREATE TABLE person_wish (
        person TEXT NOT NULL REFERENCES person(id) ON DELETE CASCADE, slot INTEGER NOT NULL,
        icon TEXT NOT NULL, text TEXT NOT NULL,
        PRIMARY KEY (person, slot)) WITHOUT ROWID;
CREATE TABLE energy_home (home TEXT PRIMARY KEY, since INTEGER NOT NULL) WITHOUT ROWID;
