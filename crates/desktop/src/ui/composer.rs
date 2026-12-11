use tact_desktop_core::Submission;

pub fn submission(text: impl Into<String>) -> Option<Submission> {
    let text = text.into();
    let text = text.trim();
    (!text.is_empty()).then(|| Submission {
        text: text.to_string(),
        attachments: Vec::new(),
        model: None,
        permission_mode: None,
    })
}
