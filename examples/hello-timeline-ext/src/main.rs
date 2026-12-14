use filmcraft_ext_sdk::api::{HostEvent, StatusTone, UiEvent, UiTree};
use filmcraft_ext_sdk::{
    Extension, HostContext, SdkResult, banner, divider, group, heading, log_view, primary_button,
    serve_stdio, text,
};
use serde_json::{Value, json};

struct HelloTimelineExt {
    log: Vec<String>,
}

impl Extension for HelloTimelineExt {
    fn render_panel(&mut self, _panel_id: &str, ctx: &HostContext) -> SdkResult<UiTree> {
        let info = ctx.timeline_info()?;
        let media = ctx.media_list()?;
        let tracks = ctx.captions_list_tracks().unwrap_or_default();

        let seq_line = match &info.active_sequence {
            Some(seq) => format!(
                "{} — {:.2}s @ {}/{} fps ({} audio clip(s), {} selected)",
                seq.name,
                seq.duration_seconds,
                seq.frame_rate_num,
                seq.frame_rate_den,
                info.audio_clips.len(),
                info.selected_clips.len(),
            ),
            None => "No sequence open".into(),
        };

        Ok(UiTree::new(vec![
            heading("Hello Timeline Inspector"),
            banner(StatusTone::Good, format!("Project: {}", info.project_name)),
            group(
                "Sequence & Media",
                vec![
                    text(seq_line),
                    text(format!("Media items: {} · Caption tracks: {}", media.len(), tracks.len())),
                    primary_button("refresh", "Refresh Timeline Snapshot", true),
                ],
            ),
            divider(),
            log_view("events", self.log.clone()),
        ]))
    }

    fn on_panel_event(&mut self, panel_id: &str, event: UiEvent, ctx: &HostContext) -> SdkResult<Option<UiTree>> {
        if let UiEvent::ButtonClicked { id } = event
            && id == "refresh"
        {
            self.log.push("Refreshed snapshot via FilmCraft Extension API".into());
            ctx.toast("info", "Timeline Inspector", "Timeline snapshot updated")?;
            return Ok(Some(self.render_panel(panel_id, ctx)?));
        }
        Ok(None)
    }

    fn on_command(&mut self, command_id: &str, _args: Value, ctx: &HostContext) -> SdkResult<Value> {
        if command_id == "summarize" {
            let info = ctx.timeline_info()?;
            return Ok(json!({
                "project": info.project_name,
                "activeSequence": info.active_sequence,
                "audioClips": info.audio_clips.len(),
            }));
        }
        Ok(Value::Null)
    }

    fn on_host_event(&mut self, event: HostEvent, ctx: &HostContext) {
        self.log.push(format!("Event: {event:?}"));
        let _ = ctx.invalidate_panel("inspector");
    }
}

fn main() {
    let ext = HelloTimelineExt { log: vec!["Extension ready.".into()] };
    if let Err(err) = serve_stdio(ext) {
        eprintln!("hello-timeline-ext error: {err}");
        std::process::exit(1);
    }
}
