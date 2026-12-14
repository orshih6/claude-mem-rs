use rusqlite::{params, OptionalExtension, Row};
use sha2::{Digest, Sha256};

use crate::{
    json_list, now_ms, parse_list, Db, Error, NewObservation, Observation, ProjectScope, Result,
    StoredObservation,
};

const COLUMNS: &str = "o.id, o.memory_session_id, o.project, o.merged_into_project, o.type, o.title, \
     o.subtitle, o.narrative, o.text, o.facts, o.concepts, o.files_read, o.files_modified, \
     o.prompt_number, o.discovery_tokens, o.content_hash, o.generated_by, o.agent_type, o.agent_id, \
     o.metadata, o.occurrence_count, o.relevance_count, o.created_at_epoch, o.reinforcement_dates, \
     o.expires_at";

fn from_row(r: &Row<'_>) -> rusqlite::Result<Observation> {
    let metadata: Option<String> = r.get(19)?;
    Ok(Observation {
        id: r.get(0)?,
        memory_session_id: r.get(1)?,
        project: r.get(2)?,
        merged_into_project: r.get(3)?,
        obs_type: r.get(4)?,
        title: r.get(5)?,
        subtitle: r.get(6)?,
        narrative: r.get(7)?,
        text: r.get(8)?,
        facts: parse_list(r.get(9)?),
        concepts: parse_list(r.get(10)?),
        files_read: parse_list(r.get(11)?),
        files_modified: parse_list(r.get(12)?),
        prompt_number: r.get(13)?,
        discovery_tokens: r.get(14)?,
        content_hash: r.get(15)?,
        generated_by: r.get(16)?,
        agent_type: r.get(17)?,
        agent_id: r.get(18)?,
        metadata: metadata.and_then(|m| serde_json::from_str(&m).ok()),
        occurrence_count: r.get(20)?,
        relevance_count: r.get(21)?,
        created_at_epoch: r.get(22)?,
        reinforcement_dates: crate::reinforce::parse_dates(
            r.get::<_, Option<String>>(23)?.as_deref(),
        ),
        expires_at: r.get(24)?,
    })
}

/// SQL that keeps observations whose expiry day is today (UTC) or later, or
/// that never expire. `alias` is the observations table's alias.
pub fn not_expired_sql(alias: &str) -> String {
    format!("({alias}.expires_at IS NULL OR {alias}.expires_at >= date('now'))")
}

/// Checks an expiry date and returns it as `YYYY-MM-DD`.
pub fn parse_expiry(text: &str) -> Result<String> {
    let t = text.trim();
    chrono::NaiveDate::parse_from_str(t, "%Y-%m-%d")
        .map(|d| d.format("%Y-%m-%d").to_string())
        .map_err(|_| Error::Invalid(format!("expiry date {t:?} is not YYYY-MM-DD")))
}

/// The duplicate key for an observation. Same function as claude-mem's
/// `computeObservationContentHash` (`src/services/sqlite/observations/store.ts`),
/// so imported rows and new rows dedupe against each other.
pub fn observation_content_hash(
    memory_session_id: &str,
    title: Option<&str>,
    narrative: Option<&str>,
) -> String {
    let fields = [
        memory_session_id,
        title.unwrap_or(""),
        narrative.unwrap_or(""),
    ];
    if fields.iter().any(|f| f.contains('\0')) {
        let json = serde_json::to_string(&fields).unwrap_or_default();
        format!("tuple-{}", hex::encode(Sha256::digest(json.as_bytes())))
    } else {
        let digest = Sha256::digest(fields.join("\0").as_bytes());
        hex::encode(digest)[..16].to_string()
    }
}

impl Db<'_> {
    /// Stores an observation. An identical one (same session, title and
    /// narrative) is not stored twice: its `occurrence_count` goes up and its
    /// id is returned with `inserted = false`.
    pub fn insert_observation(&self, new: &NewObservation) -> Result<StoredObservation> {
        if new.obs_type.trim().is_empty() {
            return Err(Error::Invalid("empty observation type".into()));
        }
        let has_title = new.title.as_deref().is_some_and(|t| !t.trim().is_empty());
        let has_body = new
            .narrative
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
            || new.text.as_deref().is_some_and(|t| !t.trim().is_empty());
        if !has_title && !has_body {
            return Err(Error::Invalid(
                "observation has no title and no body".into(),
            ));
        }
        let hash = observation_content_hash(
            &new.memory_session_id,
            new.title.as_deref(),
            new.narrative.as_deref(),
        );
        let metadata = new
            .metadata
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let expires_at = new.expires_at.as_deref().map(parse_expiry).transpose()?;
        let created = new.created_at_epoch.unwrap_or_else(now_ms);
        // claude-mem seeds the history with the creation day; ranking skips
        // that day, so it only takes one of the ten slots, as there.
        let seed_day = crate::reinforce::iso_day(crate::reinforce::epoch_ms(created));
        let seed = serde_json::to_string(&[&seed_day])?;
        self.atomic(|| {
            let (id, count): (i64, i64) = self.conn.query_row(
                "INSERT INTO observations (memory_session_id, project, type, title, subtitle, narrative, text,
                    facts, concepts, files_read, files_modified, prompt_number, discovery_tokens, content_hash,
                    generated_by, agent_type, agent_id, metadata, created_at_epoch,
                    reinforcement_dates, last_reinforced, expires_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22)
                 ON CONFLICT (memory_session_id, content_hash)
                 DO UPDATE SET occurrence_count = occurrence_count + 1,
                    expires_at = coalesce(excluded.expires_at, expires_at)
                 RETURNING id, occurrence_count",
                params![
                    new.memory_session_id,
                    new.project,
                    new.obs_type,
                    new.title,
                    new.subtitle,
                    new.narrative,
                    new.text,
                    json_list(&new.facts),
                    json_list(&new.concepts),
                    json_list(&new.files_read),
                    json_list(&new.files_modified),
                    new.prompt_number,
                    new.discovery_tokens,
                    hash,
                    new.generated_by,
                    new.agent_type,
                    new.agent_id,
                    metadata,
                    created,
                    seed,
                    seed_day,
                    expires_at,
                ],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )?;
            let inserted = count == 1;
            if inserted {
                self.index_observation_files(id, &new.files_read, &new.files_modified)?;
                if let Some(o) = self.observation(id)? {
                    self.index_observation_entities(&o)?;
                }
            } else {
                // An exact duplicate re-confirms the stored row (claude-mem's
                // storeObservations does the same on every duplicate path).
                self.reinforce_observation(id, created)?;
            }
            Ok(StoredObservation { id, inserted })
        })
    }

    /// Adds the observation's paths to the file index (`observation_files`).
    pub fn index_observation_files(
        &self,
        id: i64,
        read: &[String],
        modified: &[String],
    ) -> Result<()> {
        let mut stmt = self.conn.prepare_cached(
            "INSERT OR IGNORE INTO observation_files (path, observation_id, kind) VALUES (?1, ?2, ?3)",
        )?;
        for path in read.iter().filter(|p| !p.trim().is_empty()) {
            stmt.execute(params![path, id, "read"])?;
        }
        for path in modified.iter().filter(|p| !p.trim().is_empty()) {
            stmt.execute(params![path, id, "modified"])?;
        }
        Ok(())
    }

    pub fn observation(&self, id: i64) -> Result<Option<Observation>> {
        Ok(self
            .conn
            .query_row(
                &format!("SELECT {COLUMNS} FROM observations o WHERE o.id = ?1"),
                [id],
                from_row,
            )
            .optional()?)
    }

    /// Observations by id, limited to the scope, in the order the ids were
    /// given. Unknown or out-of-scope ids are left out.
    pub fn observations_by_ids(
        &self,
        ids: &[i64],
        scope: &ProjectScope,
    ) -> Result<Vec<Observation>> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("o", true, &mut params);
        let id_list = ids
            .iter()
            .map(|i| i.to_string())
            .collect::<Vec<_>>()
            .join(",");
        let sql =
            format!("SELECT {COLUMNS} FROM observations o WHERE o.id IN ({id_list}) AND {cond}");
        let mut stmt = self.conn.prepare(&sql)?;
        let rows: Vec<Observation> = stmt
            .query_map(rusqlite::params_from_iter(params.iter()), from_row)?
            .collect::<rusqlite::Result<_>>()?;
        let mut out = Vec::with_capacity(rows.len());
        for id in ids {
            if let Some(o) = rows.iter().find(|o| o.id == *id) {
                if !out.iter().any(|x: &Observation| x.id == *id) {
                    out.push(o.clone());
                }
            }
        }
        Ok(out)
    }

    /// Newest observations in scope. `types` filters by observation type
    /// when not empty. `before_epoch` pages backwards. Expired rows are
    /// included (the viewer and export show them).
    pub fn recent_observations(
        &self,
        scope: &ProjectScope,
        types: &[String],
        limit: usize,
        before_epoch: Option<i64>,
    ) -> Result<Vec<Observation>> {
        self.recent_observations_where(scope, types, limit, before_epoch, false)
    }

    /// As [`Db::recent_observations`], without expired rows (for context).
    pub fn recent_live_observations(
        &self,
        scope: &ProjectScope,
        types: &[String],
        limit: usize,
    ) -> Result<Vec<Observation>> {
        self.recent_observations_where(scope, types, limit, None, true)
    }

    fn recent_observations_where(
        &self,
        scope: &ProjectScope,
        types: &[String],
        limit: usize,
        before_epoch: Option<i64>,
        live: bool,
    ) -> Result<Vec<Observation>> {
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("o", true, &mut params);
        let mut sql = format!("SELECT {COLUMNS} FROM observations o WHERE {cond}");
        if live {
            sql.push_str(&format!(" AND {}", not_expired_sql("o")));
        }
        if !types.is_empty() {
            sql.push_str(&format!(
                " AND o.type IN ({})",
                vec!["?"; types.len()].join(",")
            ));
            params.extend(types.iter().cloned());
        }
        if let Some(b) = before_epoch {
            sql.push_str(&format!(" AND o.created_at_epoch < {b}"));
        }
        sql.push_str(&format!(
            " ORDER BY o.created_at_epoch DESC, o.id DESC LIMIT {limit}"
        ));
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Observations that read or modified `path`, newest first. Expired rows
    /// are left out (this feeds the file context).
    pub fn observations_for_file(
        &self,
        scope: &ProjectScope,
        path: &str,
        limit: usize,
    ) -> Result<Vec<Observation>> {
        let mut params: Vec<String> = vec![path.to_string()];
        let cond = scope.sql("o", true, &mut params);
        let live = not_expired_sql("o");
        let sql = format!(
            "SELECT {COLUMNS} FROM observations o
             WHERE o.id IN (SELECT observation_id FROM observation_files WHERE path = ?1) AND {cond}
               AND {live}
             ORDER BY o.created_at_epoch DESC, o.id DESC LIMIT {limit}"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(params.iter()), from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// All observations of one session, oldest first.
    pub fn observations_for_session(&self, memory_session_id: &str) -> Result<Vec<Observation>> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT {COLUMNS} FROM observations o WHERE o.memory_session_id = ?1
             ORDER BY o.created_at_epoch, o.id"
        ))?;
        let rows = stmt.query_map([memory_session_id], from_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Counts a use of these observations (shown in context or fetched by
    /// search). Feeds ranking later.
    pub fn bump_relevance(&self, ids: &[i64]) -> Result<()> {
        self.atomic(|| {
            let mut stmt = self.conn.prepare_cached(
                "UPDATE observations SET relevance_count = relevance_count + 1 WHERE id = ?1",
            )?;
            for id in ids {
                stmt.execute([id])?;
            }
            Ok(())
        })
    }

    /// Sets (or with `None` clears) an observation's expiry day. Returns
    /// false when there is no such row.
    pub fn set_observation_expiry(&self, id: i64, expires_at: Option<&str>) -> Result<bool> {
        let day = expires_at.map(parse_expiry).transpose()?;
        Ok(self.conn.execute(
            "UPDATE observations SET expires_at = ?2 WHERE id = ?1",
            params![id, day],
        )? == 1)
    }

    /// Records a re-confirmation of an observation on the UTC day of `at_ms`
    /// (claude-mem's `reinforceObservation`). A second one on the same day
    /// changes nothing. Returns whether the row changed.
    pub fn reinforce_observation(&self, id: i64, at_ms: i64) -> Result<bool> {
        let raw: Option<Option<String>> = self
            .conn
            .query_row(
                "SELECT reinforcement_dates FROM observations WHERE id = ?1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let Some(raw) = raw else { return Ok(false) };
        let current = crate::reinforce::parse_dates(raw.as_deref());
        let day = crate::reinforce::iso_day(crate::reinforce::epoch_ms(at_ms));
        let Some(next) = crate::reinforce::append_day(&current, &day) else {
            return Ok(false);
        };
        self.conn.execute(
            "UPDATE observations SET reinforcement_dates = ?2, last_reinforced = ?3 WHERE id = ?1",
            params![id, serde_json::to_string(&next)?, next.last()],
        )?;
        Ok(true)
    }

    /// [`Self::reinforce_observation`] for several rows, in one transaction.
    /// Returns how many changed.
    pub fn reinforce_observations(&self, ids: &[i64], at_ms: i64) -> Result<usize> {
        self.atomic(|| {
            let mut changed = 0;
            for id in ids {
                if self.reinforce_observation(*id, at_ms)? {
                    changed += 1;
                }
            }
            Ok(changed)
        })
    }

    /// Records that every row of `from` now also belongs to `into` (for
    /// example a worktree joined its main repository). Rows keep their own
    /// project. Returns the number of rows changed.
    pub fn merge_project(&self, from: &str, into: &str) -> Result<usize> {
        self.atomic(|| {
            let a = self.conn.execute(
                "UPDATE observations SET merged_into_project = ?2 WHERE project = ?1 COLLATE NOCASE",
                params![from, into],
            )?;
            let b = self.conn.execute(
                "UPDATE summaries SET merged_into_project = ?2 WHERE project = ?1 COLLATE NOCASE",
                params![from, into],
            )?;
            Ok(a + b)
        })
    }

    pub fn delete_observation(&self, id: i64) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM observations WHERE id = ?1", [id])?
            == 1)
    }

    /// Number of observations in scope.
    pub fn count_observations(&self, scope: &ProjectScope) -> Result<i64> {
        let mut params: Vec<String> = Vec::new();
        let cond = scope.sql("o", true, &mut params);
        Ok(self.conn.query_row(
            &format!("SELECT COUNT(*) FROM observations o WHERE {cond}"),
            rusqlite::params_from_iter(params.iter()),
            |r| r.get(0),
        )?)
    }
}
