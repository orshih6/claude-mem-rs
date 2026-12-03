-- A claude-mem database built by claude-mem 09f100c (schema v77)
-- with its own SessionStore and SessionSearch, seeded by
-- scripts/fixtures/claude-mem-seed.ts. Apache-2.0, see NOTICE.
/* WARNING: Script requires that SQLITE_DBCONFIG_DEFENSIVE be disabled */
PRAGMA foreign_keys=OFF;
BEGIN TRANSACTION;
CREATE TABLE schema_versions (
        id INTEGER PRIMARY KEY,
        version INTEGER UNIQUE NOT NULL,
        applied_at TEXT NOT NULL
      );
INSERT INTO schema_versions VALUES(1,4,'2026-12-03T05:09:55.342Z');
INSERT INTO schema_versions VALUES(2,5,'2026-12-03T05:09:55.342Z');
INSERT INTO schema_versions VALUES(3,6,'2026-12-03T05:09:55.343Z');
INSERT INTO schema_versions VALUES(4,7,'2026-12-03T05:09:55.343Z');
INSERT INTO schema_versions VALUES(5,8,'2026-12-03T05:09:55.344Z');
INSERT INTO schema_versions VALUES(6,9,'2026-12-03T05:09:55.345Z');
INSERT INTO schema_versions VALUES(7,10,'2026-12-03T05:09:55.345Z');
INSERT INTO schema_versions VALUES(8,11,'2026-12-03T05:09:55.345Z');
INSERT INTO schema_versions VALUES(9,16,'2026-12-03T05:09:55.346Z');
INSERT INTO schema_versions VALUES(10,17,'2026-12-03T05:09:55.346Z');
INSERT INTO schema_versions VALUES(11,20,'2026-12-03T05:09:55.346Z');
INSERT INTO schema_versions VALUES(12,21,'2026-12-03T05:09:55.346Z');
INSERT INTO schema_versions VALUES(13,22,'2026-12-03T05:09:55.347Z');
INSERT INTO schema_versions VALUES(14,23,'2026-12-03T05:09:55.347Z');
INSERT INTO schema_versions VALUES(15,24,'2026-12-03T05:09:55.347Z');
INSERT INTO schema_versions VALUES(16,26,'2026-12-03T05:09:55.347Z');
INSERT INTO schema_versions VALUES(17,27,'2026-12-03T05:09:55.349Z');
INSERT INTO schema_versions VALUES(18,29,'2026-12-03T05:09:55.349Z');
INSERT INTO schema_versions VALUES(19,30,'2026-12-03T05:09:55.349Z');
INSERT INTO schema_versions VALUES(20,31,'2026-12-03T05:09:55.350Z');
INSERT INTO schema_versions VALUES(21,28,'2026-12-03T05:09:55.350Z');
INSERT INTO schema_versions VALUES(22,32,'2026-12-03T05:09:55.350Z');
INSERT INTO schema_versions VALUES(23,33,'2026-12-03T05:09:55.351Z');
INSERT INTO schema_versions VALUES(24,34,'2026-12-03T05:09:55.351Z');
INSERT INTO schema_versions VALUES(25,35,'2026-12-03T05:09:55.352Z');
INSERT INTO schema_versions VALUES(26,39,'2026-12-03T05:09:55.353Z');
INSERT INTO schema_versions VALUES(27,41,'2026-12-03T05:09:55.354Z');
INSERT INTO schema_versions VALUES(28,42,'2026-12-03T05:09:55.355Z');
INSERT INTO schema_versions VALUES(29,44,'2026-12-03T05:09:55.356Z');
INSERT INTO schema_versions VALUES(30,45,'2026-12-03T05:09:55.356Z');
INSERT INTO schema_versions VALUES(31,46,'2026-12-03T05:09:55.357Z');
INSERT INTO schema_versions VALUES(32,47,'2026-12-03T05:09:55.357Z');
INSERT INTO schema_versions VALUES(33,48,'2026-12-03T05:09:55.357Z');
INSERT INTO schema_versions VALUES(34,49,'2026-12-03T05:09:55.357Z');
INSERT INTO schema_versions VALUES(35,50,'2026-12-03T05:09:55.358Z');
INSERT INTO schema_versions VALUES(36,51,'2026-12-03T05:09:55.359Z');
INSERT INTO schema_versions VALUES(37,75,'2026-12-03T05:09:55.359Z');
INSERT INTO schema_versions VALUES(38,73,'2026-12-03T05:09:55.360Z');
INSERT INTO schema_versions VALUES(39,74,'2026-12-03T05:09:55.360Z');
INSERT INTO schema_versions VALUES(40,52,'2026-12-03T05:09:55.360Z');
INSERT INTO schema_versions VALUES(41,56,'2026-12-03T05:09:55.362Z');
INSERT INTO schema_versions VALUES(42,65,'2026-12-03T05:09:55.362Z');
INSERT INTO schema_versions VALUES(43,57,'2026-12-03T05:09:55.363Z');
INSERT INTO schema_versions VALUES(44,53,'2026-12-03T05:09:55.364Z');
INSERT INTO schema_versions VALUES(45,54,'2026-12-03T05:09:55.364Z');
INSERT INTO schema_versions VALUES(46,55,'2026-12-03T05:09:55.365Z');
INSERT INTO schema_versions VALUES(47,58,'2026-12-03T05:09:55.366Z');
INSERT INTO schema_versions VALUES(48,59,'2026-12-03T05:09:55.366Z');
INSERT INTO schema_versions VALUES(49,60,'2026-12-03T05:09:55.366Z');
INSERT INTO schema_versions VALUES(50,61,'2026-12-03T05:09:55.367Z');
INSERT INTO schema_versions VALUES(51,66,'2026-12-03T05:09:55.368Z');
INSERT INTO schema_versions VALUES(52,67,'2026-12-03T05:09:55.368Z');
INSERT INTO schema_versions VALUES(53,62,'2026-12-03T05:09:55.369Z');
INSERT INTO schema_versions VALUES(54,63,'2026-12-03T05:09:55.369Z');
INSERT INTO schema_versions VALUES(55,64,'2026-12-03T05:09:55.370Z');
INSERT INTO schema_versions VALUES(56,68,'2026-12-03T05:09:55.371Z');
INSERT INTO schema_versions VALUES(57,76,'2026-12-03T05:09:55.371Z');
INSERT INTO schema_versions VALUES(58,77,'2026-12-03T05:09:55.371Z');
INSERT INTO schema_versions VALUES(59,69,'2026-12-03T05:09:55.373Z');
INSERT INTO schema_versions VALUES(60,70,'2026-12-03T05:09:55.373Z');
INSERT INTO schema_versions VALUES(61,71,'2026-12-03T05:09:55.373Z');
INSERT INTO schema_versions VALUES(62,72,'2026-12-03T05:09:55.373Z');
CREATE TABLE sdk_sessions (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        content_session_id TEXT NOT NULL,
        memory_session_id TEXT UNIQUE,
        project TEXT NOT NULL,
        platform_source TEXT NOT NULL DEFAULT 'claude',
        user_prompt TEXT,
        started_at TEXT NOT NULL,
        started_at_epoch INTEGER NOT NULL,
        completed_at TEXT,
        completed_at_epoch INTEGER,
        status TEXT CHECK(status IN ('active', 'completed', 'failed')) NOT NULL DEFAULT 'active'
      , worker_port INTEGER, prompt_counter INTEGER DEFAULT 0, custom_title TEXT, observed_model TEXT, observed_billing TEXT, cwd TEXT, project_key_source TEXT);
INSERT INTO sdk_sessions VALUES(1,'cc-session-a','mem-session-a','shop','claude','Fix the login timeout in src/login.rs','2026-12-03T05:09:55.378Z',1796274595378,NULL,NULL,'active',NULL,0,NULL,NULL,NULL,NULL,NULL);
INSERT INTO sdk_sessions VALUES(2,'cc-session-b','mem-session-b','blog','claude','Why is the RSS feed empty?','2026-12-03T05:09:55.426Z',1796274595426,NULL,NULL,'active',NULL,0,NULL,NULL,NULL,NULL,NULL);
CREATE TABLE IF NOT EXISTS "session_summaries" (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        memory_session_id TEXT NOT NULL,
        project TEXT NOT NULL,
        request TEXT,
        investigated TEXT,
        learned TEXT,
        completed TEXT,
        next_steps TEXT,
        files_read TEXT,
        files_edited TEXT,
        notes TEXT,
        prompt_number INTEGER,
        created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL, discovery_tokens INTEGER DEFAULT 0, merged_into_project TEXT, synced_at INTEGER, origin_device_id TEXT, origin_local_id TEXT, sync_rev TEXT NOT NULL DEFAULT '1',
        FOREIGN KEY(memory_session_id) REFERENCES sdk_sessions(memory_session_id) ON DELETE CASCADE ON UPDATE CASCADE
      );
INSERT INTO session_summaries VALUES(1,'mem-session-a','shop','Fix the login timeout','How src/login.rs sets the session cookie','The cookie max-age was 60 seconds','Raised the max-age to 3600 and added a regression test','Check the remember-me cookie too','["src/login.rs"]','["src/login.rs","tests/login_test.rs"]',NULL,3,'2026-11-30T10:12:00.000Z',1796033520000,300,NULL,NULL,NULL,NULL,'1');
CREATE TABLE IF NOT EXISTS "observations" (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        memory_session_id TEXT NOT NULL,
        project TEXT NOT NULL,
        text TEXT,
        type TEXT NOT NULL,
        title TEXT,
        subtitle TEXT,
        facts TEXT,
        narrative TEXT,
        concepts TEXT,
        files_read TEXT,
        files_modified TEXT,
        prompt_number INTEGER,
        created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL, discovery_tokens INTEGER DEFAULT 0, content_hash TEXT, generated_by_model TEXT, relevance_count INTEGER DEFAULT 0, merged_into_project TEXT, agent_type TEXT, agent_id TEXT, metadata TEXT, synced_at INTEGER, origin_device_id TEXT, origin_local_id TEXT, sync_rev TEXT NOT NULL DEFAULT '1', occurrence_count INTEGER NOT NULL DEFAULT 1, title_norm_key TEXT, reinforcement_dates TEXT, last_reinforced TEXT,
        FOREIGN KEY(memory_session_id) REFERENCES sdk_sessions(memory_session_id) ON DELETE CASCADE ON UPDATE CASCADE
      );
INSERT INTO observations VALUES(1,'mem-session-a','shop',NULL,'discovery','Login timeout comes from the session cookie max-age','Cookie expires after 60 seconds','["src/login.rs sets max_age to 60","The default should be 3600"]','The login page logs users out after a minute because the session cookie max-age is 60 seconds.','["how-it-works","gotcha"]','["src/login.rs"]','[]',1,'2026-11-30T10:01:00.000Z',1796032860000,1200,'9737be7abaee7dab','claude-haiku',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'1',1,'79028d243b4b32b77eb6b35e19caac55','["2026-11-30"]','2026-11-30');
INSERT INTO observations VALUES(2,'mem-session-a','shop',NULL,'bugfix','Raised the session cookie max-age to one hour','max_age 60 -> 3600','["Changed SESSION_MAX_AGE in src/login.rs"]','Set the cookie max-age to 3600 seconds so sessions last an hour.','["problem-solution"]','["src/login.rs"]','["src/login.rs"]',1,'2026-11-30T10:02:00.000Z',1796032920000,800,'0d475ba95b27810b','claude-haiku',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'1',1,'cc70e4788d28ce31f8a92a75df6c0da6','["2026-11-30"]','2026-11-30');
INSERT INTO observations VALUES(3,'mem-session-a','shop',NULL,'change','Added a regression test for the cookie lifetime',NULL,'["tests/login_test.rs checks max_age"]','A test now fails if the session cookie lasts less than an hour.','["what-changed"]','[]','["tests/login_test.rs"]',3,'2026-11-30T10:11:00.000Z',1796033460000,500,'73400de4f507b72a','claude-haiku',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'1',1,'fa028cdbbe5e6947aefbb120289440f6','["2026-11-30"]','2026-11-30');
INSERT INTO observations VALUES(4,'mem-session-b','blog',NULL,'discovery','RSS feed skips posts without a publish date','Drafts have no date','["feed.xml is built from posts with published_at"]','The RSS builder filters out posts whose published_at is null, and every post is still a draft.','["how-it-works"]','["src/feed.rs"]','[]',1,'2026-11-30T11:01:00.000Z',1796036460000,700,'495b88c2c503fbb8','claude-haiku',0,NULL,NULL,NULL,NULL,NULL,NULL,NULL,'1',1,'f736b78566972395b3578960527c48c3','["2026-11-30"]','2026-11-30');
CREATE TABLE pending_messages (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        session_db_id INTEGER NOT NULL,
        content_session_id TEXT NOT NULL,
        message_type TEXT NOT NULL CHECK(message_type IN ('observation', 'summarize')),
        tool_name TEXT,
        tool_input TEXT,
        tool_response TEXT,
        cwd TEXT,
        last_user_message TEXT,
        last_assistant_message TEXT,
        prompt_number INTEGER,
        status TEXT NOT NULL DEFAULT 'pending' CHECK(status IN ('pending', 'processing')),
        created_at_epoch INTEGER NOT NULL, agent_type TEXT, agent_id TEXT, tool_use_id TEXT,
        FOREIGN KEY (session_db_id) REFERENCES sdk_sessions(id) ON DELETE CASCADE
      );
INSERT INTO pending_messages VALUES(1,2,'cc-session-b','observation','Read','{"file_path":"src/feed.rs"}',NULL,NULL,NULL,NULL,NULL,'pending',1796036520000,NULL,NULL,NULL);
CREATE TABLE IF NOT EXISTS "user_prompts" (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        session_db_id INTEGER,
        content_session_id TEXT NOT NULL,
        prompt_number INTEGER NOT NULL,
        prompt_text TEXT NOT NULL,
        created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL, synced_at INTEGER, origin_device_id TEXT, origin_local_id TEXT, sync_rev TEXT NOT NULL DEFAULT '1', native_prompt_id TEXT, native_prompt_hash TEXT, workspace_sync_account TEXT,
        FOREIGN KEY(session_db_id) REFERENCES sdk_sessions(id) ON DELETE CASCADE
      );
INSERT INTO user_prompts VALUES(1,1,'cc-session-a',1,'Fix the login timeout in src/login.rs','2026-11-30T10:00:00.000Z',1796032800000,NULL,NULL,NULL,'1',NULL,NULL,NULL);
INSERT INTO user_prompts VALUES(2,1,'cc-session-a',3,'Add a regression test for the session cookie','2026-11-30T10:10:00.000Z',1796033400000,NULL,NULL,NULL,'1',NULL,NULL,NULL);
INSERT INTO user_prompts VALUES(3,2,'cc-session-b',1,'Why is the RSS feed empty?','2026-11-30T11:00:00.000Z',1796036400000,NULL,NULL,NULL,'1',NULL,NULL,NULL);
CREATE TABLE sync_state (
        k TEXT PRIMARY KEY,
        v TEXT
      );
CREATE TABLE sync_outbox (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        op_uuid TEXT NOT NULL UNIQUE,
        rev TEXT NOT NULL DEFAULT '1',
        body TEXT NOT NULL,
        canonical_body TEXT,
        operation_sha256 TEXT,
        created_at_epoch INTEGER NOT NULL
      );
CREATE TABLE sync_recovery_jobs (
    id TEXT PRIMARY KEY, preview_token TEXT NOT NULL UNIQUE, device_id TEXT NOT NULL,
    scope_json TEXT NOT NULL, epoch TEXT, status TEXT NOT NULL, pause_reason TEXT,
    created_at_epoch INTEGER NOT NULL, updated_at_epoch INTEGER NOT NULL);
CREATE TABLE sync_recovery_items (
    job_id TEXT NOT NULL, kind TEXT NOT NULL, origin_local_id TEXT NOT NULL, entity_id TEXT NOT NULL,
    selected_rev TEXT NOT NULL, selected_sha256 TEXT NOT NULL, estimated_bytes INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'selected', queued_rev TEXT, queued_sha256 TEXT, queued_epoch TEXT,
    acknowledged_epoch TEXT, detail TEXT, updated_at_epoch INTEGER NOT NULL,
    PRIMARY KEY(job_id, kind, origin_local_id));
CREATE TABLE sync_recovery_receipts (
    id INTEGER PRIMARY KEY AUTOINCREMENT, job_id TEXT NOT NULL, entity_id TEXT NOT NULL,
    entity_rev TEXT NOT NULL, operation_sha256 TEXT NOT NULL, epoch TEXT, event TEXT NOT NULL,
    created_at_epoch INTEGER NOT NULL);
CREATE TABLE sync_entity_heads (
    entity_id TEXT PRIMARY KEY,
    kind TEXT NOT NULL CHECK (kind IN ('observation', 'summary', 'prompt', 'work_state')),
    origin_device_id TEXT NOT NULL,
    origin_local_id TEXT NOT NULL,
    entity_rev TEXT NOT NULL,
    operation_sha256 TEXT NOT NULL,
    deleted INTEGER NOT NULL CHECK (deleted IN (0, 1)),
    updated_at_epoch INTEGER NOT NULL
  );
CREATE TABLE sync_content_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    entity_id TEXT NOT NULL,
    kind TEXT NOT NULL CHECK (kind IN ('observation', 'summary', 'prompt', 'work_state')),
    origin_local_id TEXT NOT NULL,
    entity_rev TEXT NOT NULL,
    body TEXT NOT NULL,
    operation_sha256 TEXT NOT NULL,
    deleted INTEGER NOT NULL DEFAULT 0 CHECK (deleted IN (0, 1)),
    created_at_epoch INTEGER NOT NULL,
    UNIQUE(entity_id, entity_rev)
  );
CREATE TABLE sync_dead_letter (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        lane TEXT NOT NULL CHECK (lane IN ('content', 'mutation')),
        queue_key TEXT NOT NULL,
        kind TEXT,
        origin_local_id TEXT,
        entity_rev TEXT,
        reason TEXT NOT NULL,
        raw_body TEXT,
        created_at_epoch INTEGER NOT NULL,
        UNIQUE(lane, queue_key, entity_rev, reason)
      );
CREATE TABLE sync_pull_quarantine (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        epoch TEXT NOT NULL,
        seq TEXT NOT NULL,
        kind TEXT,
        entity_id TEXT,
        origin_device_id TEXT,
        origin_local_id TEXT,
        entity_rev TEXT,
        operation_sha256 TEXT,
        reason TEXT NOT NULL,
        raw_body TEXT NOT NULL,
        retryable INTEGER NOT NULL DEFAULT 0 CHECK (retryable IN (0, 1)),
        created_at_epoch INTEGER NOT NULL,
        UNIQUE(epoch, seq)
      );
CREATE TABLE sync_launch_exclusions (
    kind TEXT NOT NULL CHECK (kind IN ('observation', 'summary', 'prompt', 'work_state')),
    origin_local_id TEXT NOT NULL,
    through_rev TEXT NOT NULL,
    PRIMARY KEY (kind, origin_local_id)
  );
CREATE TABLE tool_uses (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      tool_use_id TEXT NOT NULL,
      content_session_id TEXT NOT NULL,
      memory_session_id TEXT,
      session_db_id INTEGER,
      project TEXT NOT NULL,
      platform_source TEXT NOT NULL DEFAULT 'claude',
      tool_name TEXT NOT NULL,
      tool_input TEXT,
      tool_response TEXT,
      cwd TEXT,
      prompt_number INTEGER,
      agent_type TEXT,
      agent_id TEXT,
      observation_id INTEGER,
      or_generation_id TEXT,
      or_session_id TEXT,
      content_hash TEXT,
      created_at TEXT NOT NULL,
      created_at_epoch INTEGER NOT NULL,
      UNIQUE(platform_source, content_session_id, tool_use_id)
    );
INSERT INTO tool_uses VALUES(1,'toolu_01','cc-session-a','mem-session-a',1,'shop','claude','Edit','{"file_path":"src/login.rs","old_string":"60","new_string":"3600"}','{"ok":true}','/work/shop',1,NULL,NULL,2,NULL,NULL,'3d56901e447a146a','2026-11-30T10:02:00.000Z',1796032920000);
CREATE TABLE committed_observation_tool_uses (
        platform_source TEXT NOT NULL,
        content_session_id TEXT NOT NULL,
        tool_use_id TEXT NOT NULL,
        committed_at_epoch_ms INTEGER NOT NULL,
        PRIMARY KEY (platform_source, content_session_id, tool_use_id)
      );
CREATE TABLE deleted_content_sessions (
        platform_source TEXT NOT NULL,
        content_session_id TEXT NOT NULL,
        deleted_at_epoch_ms INTEGER NOT NULL,
        PRIMARY KEY (platform_source, content_session_id)
      );
CREATE TABLE deleted_memory_sessions (
        memory_session_id TEXT PRIMARY KEY,
        deleted_at_epoch_ms INTEGER NOT NULL
      );
CREATE TABLE telegram_wrapups (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        platform_source TEXT NOT NULL,
        content_session_id TEXT NOT NULL,
        project TEXT NOT NULL,
        route_key TEXT NOT NULL,
        summary_created_at_epoch INTEGER NOT NULL,
        status TEXT NOT NULL CHECK(status IN ('claimed', 'sent')),
        claimed_at_epoch INTEGER NOT NULL,
        sent_at_epoch INTEGER,
        UNIQUE(platform_source, content_session_id, project, route_key)
      );
CREATE TABLE token_df (
        project TEXT    NOT NULL,
        token   TEXT    NOT NULL,
        df      INTEGER NOT NULL DEFAULT 0,
        PRIMARY KEY (project, token)
      );
CREATE TABLE dedup_meta (
        project                TEXT    PRIMARY KEY,
        doc_count              INTEGER NOT NULL DEFAULT 0,
        last_rebuild_doc_count INTEGER NOT NULL DEFAULT 0,
        deleted_since_rebuild  INTEGER NOT NULL DEFAULT 0
      );
CREATE TABLE observation_dedup_candidates (
        id               INTEGER PRIMARY KEY AUTOINCREMENT,
        observation_id   INTEGER NOT NULL,
        duplicate_of_id  INTEGER NOT NULL,
        project          TEXT    NOT NULL,
        method           TEXT    NOT NULL CHECK(method IN ('exact', 'idf_cosine')),
        score            REAL    NOT NULL,
        status           TEXT    NOT NULL DEFAULT 'pending'
                                 CHECK(status IN ('pending', 'merged', 'distinct', 'dismissed')),
        created_at       TEXT    NOT NULL,
        created_at_epoch INTEGER NOT NULL,
        metadata         TEXT,
        FOREIGN KEY (observation_id)  REFERENCES observations(id) ON DELETE CASCADE,
        FOREIGN KEY (duplicate_of_id) REFERENCES observations(id) ON DELETE CASCADE,
        UNIQUE(observation_id, duplicate_of_id)
      );
CREATE TABLE advisor_calls (
        id INTEGER PRIMARY KEY AUTOINCREMENT,
        session_db_id INTEGER NOT NULL,
        content_session_id TEXT NOT NULL,
        project TEXT NOT NULL,
        platform_source TEXT NOT NULL,
        tool_use_id TEXT NOT NULL,
        advisor_model TEXT,
        cwd TEXT,
        last_user_message TEXT,
        transcript_path TEXT,
        transcript_byte_offset INTEGER,
        advice TEXT NOT NULL,
        occurred_at_epoch INTEGER NOT NULL,
        created_at TEXT NOT NULL,
        created_at_epoch INTEGER NOT NULL,
        FOREIGN KEY (session_db_id) REFERENCES sdk_sessions(id) ON DELETE CASCADE
      );
CREATE TABLE work_state_entries (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      project TEXT NOT NULL,
      list_name TEXT NOT NULL,
      fields TEXT NOT NULL,
      created_at TEXT NOT NULL,
      created_at_epoch INTEGER NOT NULL
    , synced_at INTEGER, origin_device_id TEXT, origin_local_id TEXT, sync_rev TEXT NOT NULL DEFAULT '1');
CREATE TABLE remote_deliverable_reviews (
    platform_source TEXT NOT NULL, content_session_id TEXT NOT NULL, card_key TEXT PRIMARY KEY
  );
CREATE TABLE deliverables (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      project TEXT NOT NULL,
      content_session_id TEXT NOT NULL,
      platform_source TEXT NOT NULL,
      agent_id TEXT,
      title TEXT NOT NULL,
      kind TEXT NOT NULL,
      source_path TEXT NOT NULL,
      bucket_path TEXT NOT NULL,
      bytes INTEGER NOT NULL,
      sha256 TEXT NOT NULL,
      declared INTEGER NOT NULL DEFAULT 0,
      list_name TEXT,
      field TEXT,
      tool_use_id TEXT,
      occurred_at_epoch INTEGER NOT NULL,
      created_at TEXT NOT NULL,
      created_at_epoch INTEGER NOT NULL
    );
CREATE TABLE deliverable_review_files (
    deliverable_id INTEGER PRIMARY KEY REFERENCES deliverables(id) ON DELETE CASCADE,
    card_key TEXT NOT NULL UNIQUE,
    preview_due INTEGER
  );
CREATE TABLE deliverable_review_backfill (singleton INTEGER PRIMARY KEY CHECK(singleton=1), last_id INTEGER NOT NULL);
CREATE TABLE hook_spool_consumed (
        entry_key TEXT PRIMARY KEY,
        consumed_at_epoch_ms INTEGER NOT NULL
      );
CREATE TABLE workspace_prompt_sources (
        platform_source TEXT NOT NULL, content_session_id TEXT NOT NULL, transcript_id TEXT NOT NULL,
        prompt_row_id INTEGER REFERENCES user_prompts(id) ON DELETE SET NULL,
        PRIMARY KEY(platform_source, content_session_id, transcript_id));
CREATE TABLE observation_files (
        path TEXT NOT NULL,
        observation_id INTEGER NOT NULL REFERENCES observations(id) ON DELETE CASCADE,
        PRIMARY KEY (path, observation_id)
      );
INSERT INTO observation_files VALUES('src/login.rs',1);
INSERT INTO observation_files VALUES('src/login.rs',2);
INSERT INTO observation_files VALUES('tests/login_test.rs',3);
INSERT INTO observation_files VALUES('src/feed.rs',4);
CREATE TABLE history_replay_receipts (
      source_key TEXT PRIMARY KEY, source_digest TEXT NOT NULL, observation_ids TEXT NOT NULL
    );
CREATE TABLE private_prompt_turns (
        session_db_id INTEGER NOT NULL,
        prompt_number INTEGER NOT NULL,
        created_at_epoch INTEGER NOT NULL,
        PRIMARY KEY (session_db_id, prompt_number)
      );
INSERT INTO private_prompt_turns VALUES(1,2,1796033100000);
CREATE TABLE media_events (
        event_key TEXT PRIMARY KEY, session_db_id INTEGER NOT NULL,
        platform TEXT NOT NULL, event_identity TEXT NOT NULL,
        state TEXT NOT NULL DEFAULT 'retained' CHECK(state IN ('retained','deleted')),
        result_state TEXT NOT NULL DEFAULT 'unprocessed' CHECK(result_state IN ('unprocessed','stored','skipped')),
        created_at INTEGER NOT NULL
      , carry_prompt_number INTEGER);
CREATE TABLE media_attachments (
        id TEXT PRIMARY KEY, replay_key TEXT NOT NULL UNIQUE, provenance TEXT NOT NULL,
        recipe TEXT NOT NULL CHECK(recipe IN ('screenshot-v1','photo-v1')),
        state TEXT NOT NULL CHECK(state IN ('converting','ready','failed','deleted')),
        failure_code TEXT, encoder_version TEXT, variants TEXT,
        lease_until INTEGER NOT NULL DEFAULT 0,
        upload_state TEXT NOT NULL DEFAULT 'pending' CHECK(upload_state IN ('pending','uploaded','failed','cancelled')),
        created_at INTEGER NOT NULL
      , origin TEXT NOT NULL DEFAULT 'native', upload_attempts INTEGER NOT NULL DEFAULT 0, upload_retry_at INTEGER NOT NULL DEFAULT 0, upload_error TEXT);
CREATE TABLE media_event_refs (
        event_key TEXT NOT NULL, attachment_id TEXT NOT NULL, label TEXT NOT NULL,
        PRIMARY KEY(event_key,attachment_id), UNIQUE(event_key,label),
        FOREIGN KEY(event_key) REFERENCES media_events(event_key),
        FOREIGN KEY(attachment_id) REFERENCES media_attachments(id)
      );
CREATE TABLE observation_media_links (
        observation_id INTEGER NOT NULL, attachment_id TEXT NOT NULL, event_key TEXT NOT NULL,
        label TEXT NOT NULL, inspection TEXT NOT NULL DEFAULT 'uninspected'
          CHECK(inspection IN ('inspected','uninspected')),
        PRIMARY KEY(observation_id,attachment_id),
        FOREIGN KEY(attachment_id) REFERENCES media_attachments(id)
      );
CREATE TABLE media_cleanup_jobs (
        attachment_id TEXT PRIMARY KEY, directory TEXT NOT NULL,
        queued_at INTEGER NOT NULL, attempts INTEGER NOT NULL DEFAULT 0,
        retry_at INTEGER NOT NULL DEFAULT 0, last_error TEXT
      );
CREATE TABLE media_event_results (
        event_key TEXT NOT NULL, observation_id INTEGER NOT NULL,
        PRIMARY KEY(event_key, observation_id)
      );
CREATE TABLE media_cloud_deletions (
        attachment_id TEXT PRIMARY KEY, queued_at INTEGER NOT NULL,
        attempts INTEGER NOT NULL DEFAULT 0, retry_at INTEGER NOT NULL DEFAULT 0, last_error TEXT
      );
CREATE TABLE IF NOT EXISTS 'observations_fts_data'(id INTEGER PRIMARY KEY, block BLOB);
INSERT INTO observations_fts_data VALUES(1,X'04220d3e00250b');
INSERT INTO observations_fts_data VALUES(10,X'000000000104040004010101020101030101040101');
INSERT INTO observations_fts_data VALUES(137438953473,X'00000182053033363030010601040e0102363001120101050102120104090101610106010209020466746572010c01010401020802026765010e0a01021001040701026265010601040d03056361757365010601020b0105636f6d657301020403046f6b6965010e0801010201020e010764656661756c74010601040b0107657870697265730106010103010466726f6d0102050106676f7463686101060105050103686f770106010502010269730106010211020174010601050301056c6f67696e010e02010203010403040173010601020501036d6178010e0901020f0104060205696e757465010601020a01036f75740106010207010470616765010601020401027273010601040401077365636f6e6473010c01010601021303057373696f6e01080701020d0302747301060104050205686f756c64010601040c02027263010601040201037468650110060102020c01040a0206696d656f757401020302016f01060104080105757365727301060102060105776f726b730106010504040b0f080e0d090c0a0f0e0e090d0a090810080e0c0a0b09110d090c090f0b080c');
INSERT INTO observations_fts_data VALUES(274877906945,X'00000111053033363030020c010105010208010236300206010104010361676502140701010301020601040502016e020601020d01076368616e676564020601040202056f6f6b69650208050102040104686f757202080a01020e0102696e020601040601046c617374020601020c02046f67696e020601040801036d617802140601010201020501040401036f6e65020209010770726f626c656d02060105020106726169736564020202020173020601040901077365636f6e6473020601020903057373696f6e020804010403080173020601020b030174020601020202016f020601020a03066c7574696f6e0206010503020272630206010407010374686502080301020302016f020808010207040e0911080e0d0c090b0b11080e0b080e0d0808080d090b');
INSERT INTO observations_fts_data VALUES(412316860417,X'0000010f02306103080301020202046464656403020202026765030601040802016e030601020d01076368616e6765640306010503030465636b73030601040602056f6f6b696503080801020901056661696c73030601020502026f720302060104686f7572030601020e01026966030601020601056c61737473030601020a0203657373030601020b020769666574696d6503020902046f67696e030601040301036d6178030601040701036e6f770306010204010a72656772657373696f6e0302040201730306010405010773657373696f6e0306010208010474657374030e050102030104040501730306010402020368616e030601020c030165030807010207010477686174030601050204090909080e0b0d0c070b090c0a0c0b0a0a0f080e0f080a09');
INSERT INTO observations_fts_data VALUES(549755813889,X'0000015602306104080701021202026e64040601020d020174040c01020a01040a01076275696c646572040601020405017404060104050104646174650408090101050204726166740406010213060173040601010201056576657279040601020e0104666565640408030104020206696c7465727304060102050203726f6d0406010406010468617665040601010302026f77040601050201026973040e01020b07010404020174040601050301026e6f04060101040203756c6c040601020c01036f757404060102060104706f7374040601020f050173040e05010207010407020675626c69736804020808026564040c01020901040901037273730408020102030105736b697073040204020474696c6c040601021101037468650406010202010577686f736504060102080203697468040601040805036f757404020602046f726b7304060105040103786d6c04060104030409090b0e080c0b080c0c0d0a0b090d08090a0a0b0c0b0c0b0a0b0a0c0a080b');
CREATE TABLE IF NOT EXISTS 'observations_fts_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID;
INSERT INTO observations_fts_idx VALUES(1,X'',2);
INSERT INTO observations_fts_idx VALUES(2,X'',2);
INSERT INTO observations_fts_idx VALUES(3,X'',2);
INSERT INTO observations_fts_idx VALUES(4,X'',2);
CREATE TABLE IF NOT EXISTS 'observations_fts_docsize'(id INTEGER PRIMARY KEY, sz BLOB);
INSERT INTO observations_fts_docsize VALUES(1,X'090512000d04');
INSERT INTO observations_fts_docsize VALUES(2,X'09040d000802');
INSERT INTO observations_fts_docsize VALUES(3,X'08000d000702');
INSERT INTO observations_fts_docsize VALUES(4,X'080412000903');
CREATE TABLE IF NOT EXISTS 'observations_fts_config'(k PRIMARY KEY, v) WITHOUT ROWID;
INSERT INTO observations_fts_config VALUES('version',4);
CREATE TABLE IF NOT EXISTS 'session_summaries_fts_data'(id INTEGER PRIMARY KEY, block BLOB);
INSERT INTO session_summaries_fts_data VALUES(1,X'010408070b0600');
INSERT INTO session_summaries_fts_data VALUES(10,X'000000000101010001010101');
INSERT INTO session_summaries_fts_data VALUES(137438953473,X'000001330530333630300106010307010236300106010207010161010601030a020464646564010601030902026765010c01020501030502026e6401060103080105636865636b010601040202056f6f6b6965011201010901020301040601036669780102020103686f77010601010201056c6f67696e01080401010401036d6178010c0102040103040201650106010405010672616973656401060103020209656772657373696f6e010601030b03066d656d6265720106010404020173010601010501077365636f6e6473010601020803057373696f6e0106010108030274730106010106020272630106010103010474657374010601030c02026865011a030101070102020103030104030206696d656f757401020502016f010601030603016f010601040701037761730106010206040b09080b0c090c12080a0d0d080d100d080e0c09090b130b0808');
CREATE TABLE IF NOT EXISTS 'session_summaries_fts_idx'(segid, term, pgno, PRIMARY KEY(segid, term)) WITHOUT ROWID;
INSERT INTO session_summaries_fts_idx VALUES(1,X'',2);
CREATE TABLE IF NOT EXISTS 'session_summaries_fts_docsize'(id INTEGER PRIMARY KEY, sz BLOB);
INSERT INTO session_summaries_fts_docsize VALUES(1,X'0408070b0600');
CREATE TABLE IF NOT EXISTS 'session_summaries_fts_config'(k PRIMARY KEY, v) WITHOUT ROWID;
INSERT INTO session_summaries_fts_config VALUES('version',4);
PRAGMA writable_schema=ON;
INSERT INTO sqlite_schema(type,name,tbl_name,rootpage,sql)VALUES('table','observations_fts','observations_fts',0,'CREATE VIRTUAL TABLE observations_fts USING fts5(
          title,
          subtitle,
          narrative,
          text,
          facts,
          concepts,
          content=''observations'',
          content_rowid=''id'',
          tokenize=''unicode61''
        )');
INSERT INTO sqlite_schema(type,name,tbl_name,rootpage,sql)VALUES('table','session_summaries_fts','session_summaries_fts',0,'CREATE VIRTUAL TABLE session_summaries_fts USING fts5(
          request,
          investigated,
          learned,
          completed,
          next_steps,
          notes,
          content=''session_summaries'',
          content_rowid=''id'',
          tokenize=''unicode61''
        )');
INSERT INTO sqlite_sequence VALUES('session_summaries',1);
INSERT INTO sqlite_sequence VALUES('observations',4);
INSERT INTO sqlite_sequence VALUES('user_prompts',3);
INSERT INTO sqlite_sequence VALUES('sdk_sessions',2);
INSERT INTO sqlite_sequence VALUES('tool_uses',1);
INSERT INTO sqlite_sequence VALUES('pending_messages',1);
CREATE TRIGGER block_pre_deletion_sdk_session_insert
        BEFORE INSERT ON sdk_sessions
        WHEN EXISTS (
          SELECT 1 FROM deleted_content_sessions
          WHERE platform_source = NEW.platform_source
            AND content_session_id = NEW.content_session_id
            AND NEW.started_at_epoch <= deleted_at_epoch_ms
        ) OR EXISTS (
          SELECT 1 FROM deleted_memory_sessions
          WHERE memory_session_id = NEW.memory_session_id
        )
        BEGIN SELECT RAISE(ABORT, 'session_deleted'); END;
CREATE TRIGGER block_deleted_sdk_session_rekey
        BEFORE UPDATE OF memory_session_id, content_session_id, platform_source ON sdk_sessions
        WHEN EXISTS (
          SELECT 1 FROM deleted_memory_sessions
          WHERE memory_session_id = NEW.memory_session_id
        ) OR (
          (NEW.content_session_id IS NOT OLD.content_session_id OR NEW.platform_source IS NOT OLD.platform_source)
          AND EXISTS (
            SELECT 1 FROM deleted_content_sessions
            WHERE platform_source = NEW.platform_source
              AND content_session_id = NEW.content_session_id
          )
        )
        BEGIN SELECT RAISE(ABORT, 'session_deleted'); END;
CREATE TRIGGER block_pre_deletion_tool_use_insert
          BEFORE INSERT ON tool_uses
          WHEN EXISTS (
            SELECT 1 FROM deleted_content_sessions
            WHERE platform_source = NEW.platform_source
              AND content_session_id = NEW.content_session_id
          ) AND NOT EXISTS (
            SELECT 1 FROM sdk_sessions
            WHERE id = NEW.session_db_id
              AND platform_source = NEW.platform_source
              AND content_session_id = NEW.content_session_id
          )
          BEGIN SELECT RAISE(ABORT, 'session_deleted'); END;
CREATE TRIGGER block_pre_deletion_tool_use_update
          BEFORE UPDATE ON tool_uses
          WHEN EXISTS (
            SELECT 1 FROM deleted_content_sessions
            WHERE platform_source = NEW.platform_source
              AND content_session_id = NEW.content_session_id
          ) AND NOT EXISTS (
            SELECT 1 FROM sdk_sessions
            WHERE id = NEW.session_db_id
              AND platform_source = NEW.platform_source
              AND content_session_id = NEW.content_session_id
          )
          BEGIN SELECT RAISE(ABORT, 'session_deleted'); END;
CREATE TRIGGER remember_deleted_transcript_prompt BEFORE DELETE ON user_prompts
        WHEN OLD.origin_device_id IS NULL AND OLD.native_prompt_id GLOB 'transcript:*'
        BEGIN
          INSERT OR IGNORE INTO workspace_prompt_sources(platform_source, content_session_id, transcript_id, prompt_row_id)
          SELECT COALESCE(NULLIF(s.platform_source,''), 'claude'), s.content_session_id,
            OLD.native_prompt_id, NULL FROM sdk_sessions s WHERE s.id = OLD.session_db_id;
        END;
CREATE TRIGGER forget_private_prompt_turns AFTER DELETE ON sdk_sessions
        BEGIN
          DELETE FROM private_prompt_turns WHERE session_db_id = OLD.id;
        END;
CREATE TRIGGER media_observation_delete AFTER DELETE ON observations BEGIN
        INSERT OR IGNORE INTO media_cleanup_jobs (attachment_id, directory, queued_at)
      SELECT a.id, a.id, CAST(strftime('%s','now') AS INTEGER)*1000 FROM media_attachments a
      WHERE a.id IN (SELECT attachment_id FROM observation_media_links WHERE observation_id=OLD.id)
      AND a.state!='deleted'
      AND NOT EXISTS (SELECT 1 FROM media_event_refs r
        WHERE r.attachment_id=a.id AND NOT (0))
      AND NOT EXISTS (SELECT 1 FROM observation_media_links l
        WHERE l.attachment_id=a.id AND NOT (l.observation_id=OLD.id));
        INSERT OR IGNORE INTO media_cloud_deletions (attachment_id, queued_at)
      SELECT a.id, CAST(strftime('%s','now') AS INTEGER)*1000 FROM media_attachments a
      WHERE a.id IN (SELECT attachment_id FROM observation_media_links WHERE observation_id=OLD.id)
      AND a.state!='deleted'
      AND NOT EXISTS (SELECT 1 FROM media_event_refs r
        WHERE r.attachment_id=a.id AND NOT (0))
      AND NOT EXISTS (SELECT 1 FROM observation_media_links l
        WHERE l.attachment_id=a.id AND NOT (l.observation_id=OLD.id))
        AND a.origin='native' AND (a.upload_state='uploaded' OR a.upload_attempts>0);
        UPDATE media_attachments SET state='deleted', upload_state='cancelled'
      WHERE id IN (SELECT a.id FROM media_attachments a WHERE a.id IN (SELECT attachment_id FROM observation_media_links WHERE observation_id=OLD.id)
      AND a.state!='deleted'
      AND NOT EXISTS (SELECT 1 FROM media_event_refs r
        WHERE r.attachment_id=a.id AND NOT (0))
      AND NOT EXISTS (SELECT 1 FROM observation_media_links l
        WHERE l.attachment_id=a.id AND NOT (l.observation_id=OLD.id)));
        DELETE FROM observation_media_links WHERE observation_id=OLD.id;
        DELETE FROM media_event_results WHERE observation_id=OLD.id;
      END;
CREATE TRIGGER media_session_delete BEFORE DELETE ON sdk_sessions BEGIN
        INSERT OR IGNORE INTO media_cleanup_jobs (attachment_id, directory, queued_at)
      SELECT a.id, a.id, CAST(strftime('%s','now') AS INTEGER)*1000 FROM media_attachments a
      WHERE a.id IN (SELECT attachment_id FROM media_event_refs WHERE event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id))
      AND a.state!='deleted'
      AND NOT EXISTS (SELECT 1 FROM media_event_refs r
        WHERE r.attachment_id=a.id AND NOT (r.event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id)))
      AND NOT EXISTS (SELECT 1 FROM observation_media_links l
        WHERE l.attachment_id=a.id AND NOT (0));
        INSERT OR IGNORE INTO media_cloud_deletions (attachment_id, queued_at)
      SELECT a.id, CAST(strftime('%s','now') AS INTEGER)*1000 FROM media_attachments a
      WHERE a.id IN (SELECT attachment_id FROM media_event_refs WHERE event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id))
      AND a.state!='deleted'
      AND NOT EXISTS (SELECT 1 FROM media_event_refs r
        WHERE r.attachment_id=a.id AND NOT (r.event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id)))
      AND NOT EXISTS (SELECT 1 FROM observation_media_links l
        WHERE l.attachment_id=a.id AND NOT (0))
        AND a.origin='native' AND (a.upload_state='uploaded' OR a.upload_attempts>0);
        UPDATE media_attachments SET state='deleted', upload_state='cancelled'
      WHERE id IN (SELECT a.id FROM media_attachments a WHERE a.id IN (SELECT attachment_id FROM media_event_refs WHERE event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id))
      AND a.state!='deleted'
      AND NOT EXISTS (SELECT 1 FROM media_event_refs r
        WHERE r.attachment_id=a.id AND NOT (r.event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id)))
      AND NOT EXISTS (SELECT 1 FROM observation_media_links l
        WHERE l.attachment_id=a.id AND NOT (0)));
        DELETE FROM media_event_refs WHERE event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id);
        DELETE FROM media_event_results WHERE event_key IN (SELECT event_key FROM media_events WHERE session_db_id=OLD.id);
        UPDATE media_events SET state='deleted' WHERE session_db_id=OLD.id;
      END;
CREATE TRIGGER observations_ai AFTER INSERT ON observations BEGIN
    INSERT INTO observations_fts(rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES (new.id, new.title, new.subtitle, new.narrative, new.text, new.facts, new.concepts);
  END;
CREATE TRIGGER observations_ad AFTER DELETE ON observations BEGIN
    INSERT INTO observations_fts(observations_fts, rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES('delete', old.id, old.title, old.subtitle, old.narrative, old.text, old.facts, old.concepts);
  END;
CREATE TRIGGER observations_au
  AFTER UPDATE OF title, subtitle, narrative, text, facts, concepts ON observations BEGIN
    INSERT INTO observations_fts(observations_fts, rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES('delete', old.id, old.title, old.subtitle, old.narrative, old.text, old.facts, old.concepts);
    INSERT INTO observations_fts(rowid, title, subtitle, narrative, text, facts, concepts)
    VALUES (new.id, new.title, new.subtitle, new.narrative, new.text, new.facts, new.concepts);
  END;
CREATE TRIGGER session_summaries_ai AFTER INSERT ON session_summaries BEGIN
    INSERT INTO session_summaries_fts(rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
  END;
CREATE TRIGGER session_summaries_ad AFTER DELETE ON session_summaries BEGIN
    INSERT INTO session_summaries_fts(session_summaries_fts, rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
  END;
CREATE TRIGGER session_summaries_au
  AFTER UPDATE OF request, investigated, learned, completed, next_steps, notes ON session_summaries BEGIN
    INSERT INTO session_summaries_fts(session_summaries_fts, rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES('delete', old.id, old.request, old.investigated, old.learned, old.completed, old.next_steps, old.notes);
    INSERT INTO session_summaries_fts(rowid, request, investigated, learned, completed, next_steps, notes)
    VALUES (new.id, new.request, new.investigated, new.learned, new.completed, new.next_steps, new.notes);
  END;
CREATE INDEX idx_sdk_sessions_claude_id ON sdk_sessions(content_session_id);
CREATE INDEX idx_sdk_sessions_sdk_id ON sdk_sessions(memory_session_id);
CREATE INDEX idx_sdk_sessions_project ON sdk_sessions(project);
CREATE INDEX idx_sdk_sessions_status ON sdk_sessions(status);
CREATE INDEX idx_sdk_sessions_started ON sdk_sessions(started_at_epoch DESC);
CREATE INDEX idx_session_summaries_sdk_session ON session_summaries(memory_session_id);
CREATE INDEX idx_session_summaries_project ON session_summaries(project);
CREATE INDEX idx_session_summaries_created ON session_summaries(created_at_epoch DESC);
CREATE INDEX idx_observations_sdk_session ON observations(memory_session_id);
CREATE INDEX idx_observations_project ON observations(project);
CREATE INDEX idx_observations_type ON observations(type);
CREATE INDEX idx_observations_created ON observations(created_at_epoch DESC);
CREATE INDEX idx_pending_messages_session ON pending_messages(session_db_id);
CREATE INDEX idx_pending_messages_status ON pending_messages(status);
CREATE INDEX idx_pending_messages_claude_session ON pending_messages(content_session_id);
CREATE INDEX idx_observations_content_hash ON observations(content_hash, created_at_epoch);
CREATE INDEX idx_sdk_sessions_platform_source ON sdk_sessions(platform_source);
CREATE INDEX idx_observations_merged_into ON observations(merged_into_project);
CREATE INDEX idx_summaries_merged_into ON session_summaries(merged_into_project);
CREATE INDEX idx_observations_agent_type ON observations(agent_type);
CREATE INDEX idx_observations_agent_id ON observations(agent_id);
CREATE UNIQUE INDEX ux_observations_session_hash
      ON observations(memory_session_id, content_hash)
    ;
CREATE INDEX idx_observations_source_fingerprint ON observations(
        project,
        CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.sourceFingerprint') END,
        id DESC
      ) WHERE CASE WHEN json_valid(metadata) THEN json_extract(metadata, '$.sourceFingerprint') END IS NOT NULL
    ;
CREATE UNIQUE INDEX ux_sdk_sessions_platform_content ON sdk_sessions(platform_source, content_session_id);
CREATE INDEX idx_user_prompts_session ON user_prompts(session_db_id);
CREATE INDEX idx_user_prompts_claude_session ON user_prompts(content_session_id);
CREATE INDEX idx_user_prompts_created ON user_prompts(created_at_epoch DESC);
CREATE INDEX idx_user_prompts_prompt_number ON user_prompts(prompt_number);
CREATE INDEX idx_user_prompts_lookup ON user_prompts(session_db_id, prompt_number);
CREATE INDEX idx_user_prompts_content_lookup ON user_prompts(content_session_id, prompt_number);
CREATE UNIQUE INDEX ux_pending_session_tool
      ON pending_messages(session_db_id, tool_use_id)
      WHERE tool_use_id IS NOT NULL
    ;
CREATE INDEX idx_observations_unsynced ON observations(id) WHERE synced_at IS NULL;
CREATE INDEX idx_session_summaries_unsynced ON session_summaries(id) WHERE synced_at IS NULL;
CREATE INDEX idx_user_prompts_unsynced ON user_prompts(id) WHERE synced_at IS NULL;
CREATE UNIQUE INDEX ux_observations_origin
        ON observations(origin_device_id, origin_local_id)
        WHERE origin_device_id IS NOT NULL
      ;
CREATE UNIQUE INDEX ux_session_summaries_origin
        ON session_summaries(origin_device_id, origin_local_id)
        WHERE origin_device_id IS NOT NULL
      ;
CREATE UNIQUE INDEX ux_user_prompts_origin
        ON user_prompts(origin_device_id, origin_local_id)
        WHERE origin_device_id IS NOT NULL
      ;
CREATE INDEX idx_sync_recovery_selection ON sync_recovery_items(job_id, status, kind, origin_local_id);
CREATE INDEX idx_sync_recovery_entity_revision ON sync_recovery_items(entity_id, queued_rev, queued_sha256);
CREATE INDEX idx_sync_recovery_jobs_active ON sync_recovery_jobs(device_id, status, created_at_epoch);
CREATE INDEX idx_sync_content_outbox_kind_pending ON sync_content_outbox(kind, deleted DESC, id);
CREATE INDEX idx_tool_uses_project ON tool_uses(project);
CREATE INDEX idx_tool_uses_project_nocase_created ON tool_uses(project COLLATE NOCASE, created_at_epoch DESC, id DESC);
CREATE INDEX idx_tool_uses_memory_session ON tool_uses(memory_session_id);
CREATE INDEX idx_tool_uses_content_session ON tool_uses(content_session_id);
CREATE INDEX idx_tool_uses_session_db_id ON tool_uses(session_db_id);
CREATE INDEX idx_tool_uses_tool_name ON tool_uses(tool_name);
CREATE INDEX idx_tool_uses_created_at_epoch ON tool_uses(created_at_epoch);
CREATE INDEX idx_tool_uses_observation_id ON tool_uses(observation_id);
CREATE INDEX idx_tool_uses_or_generation_id ON tool_uses(or_generation_id);
CREATE INDEX idx_telegram_wrapups_platform_content ON telegram_wrapups(platform_source, content_session_id);
CREATE INDEX idx_observations_title_norm ON observations(project, title_norm_key);
CREATE INDEX idx_token_df_project ON token_df(project);
CREATE INDEX idx_dedup_candidates_project ON observation_dedup_candidates(project, status);
CREATE INDEX idx_dedup_candidates_obs ON observation_dedup_candidates(observation_id);
CREATE INDEX idx_sdk_sessions_cwd ON sdk_sessions(cwd);
CREATE INDEX idx_observations_project_nocase ON observations(project COLLATE NOCASE);
CREATE INDEX idx_observations_merged_into_nocase ON observations(merged_into_project COLLATE NOCASE);
CREATE INDEX idx_summaries_project_nocase ON session_summaries(project COLLATE NOCASE);
CREATE INDEX idx_summaries_merged_into_nocase ON session_summaries(merged_into_project COLLATE NOCASE);
CREATE INDEX idx_sdk_sessions_project_nocase ON sdk_sessions(project COLLATE NOCASE);
CREATE UNIQUE INDEX idx_advisor_calls_tool_use ON advisor_calls(tool_use_id);
CREATE INDEX idx_advisor_calls_session ON advisor_calls(session_db_id);
CREATE INDEX idx_advisor_calls_project ON advisor_calls(project);
CREATE INDEX idx_advisor_calls_project_nocase ON advisor_calls(project COLLATE NOCASE);
CREATE INDEX idx_advisor_calls_occurred ON advisor_calls(occurred_at_epoch DESC);
CREATE INDEX idx_work_state_entries_project ON work_state_entries(project COLLATE NOCASE, list_name, id);
CREATE INDEX idx_work_state_entries_unsynced ON work_state_entries(id) WHERE synced_at IS NULL;
CREATE UNIQUE INDEX ux_work_state_entries_origin
    ON work_state_entries(origin_device_id, origin_local_id)
    WHERE origin_device_id IS NOT NULL
  ;
CREATE INDEX idx_remote_deliverable_reviews_session ON remote_deliverable_reviews(platform_source, content_session_id);
CREATE UNIQUE INDEX ux_deliverables_session_copy ON deliverables(platform_source, content_session_id, bucket_path);
CREATE INDEX idx_deliverables_project ON deliverables(project COLLATE NOCASE, created_at_epoch);
CREATE INDEX idx_deliverables_created ON deliverables(created_at_epoch DESC);
CREATE INDEX idx_deliverable_review_previews ON deliverable_review_files(preview_due) WHERE preview_due IS NOT NULL;
CREATE INDEX idx_observations_project_nocase_recent ON observations(project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_observations_merged_into_nocase_recent ON observations(merged_into_project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_summaries_project_nocase_recent ON session_summaries(project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_summaries_merged_into_nocase_recent ON session_summaries(merged_into_project COLLATE NOCASE, created_at_epoch DESC);
CREATE INDEX idx_sdk_sessions_project_nocase_recent
      ON sdk_sessions(project COLLATE NOCASE, started_at_epoch DESC, id DESC);
CREATE INDEX idx_observations_merged_into_nocase_project ON observations(merged_into_project COLLATE NOCASE, project);
CREATE INDEX idx_summaries_merged_into_nocase_project ON session_summaries(merged_into_project COLLATE NOCASE, project);
CREATE INDEX idx_workspace_prompt_rows ON workspace_prompt_sources(prompt_row_id);
CREATE UNIQUE INDEX idx_user_prompts_native_identity
        ON user_prompts(session_db_id, native_prompt_id) WHERE native_prompt_id IS NOT NULL;
CREATE INDEX idx_user_prompts_legacy_window
        ON user_prompts(session_db_id, created_at_epoch) WHERE native_prompt_id IS NULL;
CREATE INDEX idx_observation_files_observation ON observation_files(observation_id);
CREATE INDEX idx_media_events_session ON media_events(session_db_id);
CREATE INDEX idx_media_links_attachment ON observation_media_links(attachment_id);
CREATE INDEX idx_media_event_refs_attachment ON media_event_refs(attachment_id);
CREATE INDEX idx_media_event_results_observation ON media_event_results(observation_id);
CREATE INDEX idx_media_attachments_upload ON media_attachments(upload_state, upload_retry_at);
CREATE INDEX idx_media_events_carry ON media_events(session_db_id, carry_prompt_number)
      WHERE carry_prompt_number IS NOT NULL;
PRAGMA writable_schema=OFF;
COMMIT;
