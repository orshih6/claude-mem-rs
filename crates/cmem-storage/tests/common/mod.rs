#![allow(dead_code)]

use cmem_storage::{Db, NewObservation, NewSession, Session};

pub fn session(db: &Db<'_>, content_id: &str, project: &str) -> Session {
    db.get_or_create_session(&NewSession {
        content_session_id: content_id.to_string(),
        project: project.to_string(),
        cwd: Some(format!("/work/{project}")),
        user_prompt: Some("fix the login bug".into()),
        ..Default::default()
    })
    .expect("create session")
    .0
}

pub fn observation(s: &Session, title: &str, narrative: &str) -> NewObservation {
    NewObservation {
        memory_session_id: s.memory_session_id.clone(),
        project: s.project.clone(),
        obs_type: "bugfix".into(),
        title: Some(title.into()),
        subtitle: Some("one line".into()),
        narrative: Some(narrative.into()),
        facts: vec!["fact one".into(), "fact two".into()],
        concepts: vec!["gotcha".into()],
        files_read: vec!["src/auth.rs".into()],
        files_modified: vec!["src/login.rs".into()],
        prompt_number: Some(1),
        generated_by: Some("none".into()),
        ..Default::default()
    }
}
