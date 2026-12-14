use filmcraft_ext_sdk::api::{StatusTone, UiEvent, UiTree};
use filmcraft_ext_sdk::{
    Extension, HostContext, SdkResult, banner, divider, heading, primary_button, serve_stdio, text,
};
use serde_json::Value;

struct StarterExtension {
    last_summary: String,
}

impl Extension for StarterExtension {
    fn init(&mut self, _ctx: &HostContext, _settings: Value) -> SdkResult<()> {
        Ok(())
    }

    fn render_panel(&mut self, _panel_id: &str, ctx: &HostContext) -> SdkResult<UiTree> {
        let mut nodes = vec![
            heading("Starter FilmCraft Extension"),
            banner(StatusTone::Good, format!("Loaded in sandbox `{}`", ctx.extension_id)),
            divider(),
            text(&self.last_summary),
            primary_button("inspect", "Inspect Active Sequence", true),
        ];
        let _ = &mut nodes;
        Ok(UiTree::new(nodes))
    }

    fn on_panel_event(&mut self, panel_id: &str, event: UiEvent, ctx: &HostContext) -> SdkResult<Option<UiTree>> {
        if let UiEvent::ButtonClicked { id } = event
            && id == "inspect"
        {
            let info = ctx.timeline_info()?;
            self.last_summary = match info.active_sequence {
                Some(seq) => format!(
                    "Sequence `{}` · {:.2}s · {} audio clip(s)",
                    seq.name,
                    seq.duration_seconds,
                    info.audio_clips.len()
                ),
                None => "No sequence is currently open.".into(),
            };
            ctx.toast("info", "Starter Extension", &self.last_summary)?;
            return Ok(Some(self.render_panel(panel_id, ctx)?));
        }
        Ok(None)
    }
}

fn main() {
    let ext = StarterExtension { last_summary: "Click below to query FilmCraft's active timeline.".into() };
    if let Err(err) = serve_stdio(ext) {
        eprintln!("extension error: {err}");
        std::process::exit(1);
    }
}
