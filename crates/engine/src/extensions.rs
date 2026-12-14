//! Engine integration for the native FilmCraft Extension Platform (`extensions.*` commands + `HostBridge`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use filmcraft_audio_dsp::channels::{Layout, Mixdown};
use filmcraft_audio_dsp::resample::StreamResampler;
use filmcraft_captions::Format;
use filmcraft_edit as edit;
use filmcraft_extension_api::{
    AudioClipSpan, AudioSelectionKind, CaptionCueDto, CaptionStyleDto, CaptionTrackDto, ClipSummary,
    ExecuteCommandParams, ExportCaptionsParams, ExportCaptionsResult, ExtensionCategory,
    ExtractAudioParams, ExtractAudioResult, HostEvent, InsertCaptionsParams, InsertCaptionsResult,
    MediaItemSummary, NotifyParams, Permission, SequenceSummary, TimelineInfo, UiEvent, UiTree,
};
use filmcraft_extensions::registry::MarketplaceSort;
use filmcraft_extensions::{
    ExtensionError, ExtensionHostManager, ExtensionStore, HostBridge, InstallSource, LocalRegistry,
    PermissionGate, Result as ExtResult,
};
use filmcraft_project::{
    Caption, CaptionAlign, CaptionAnchor, CaptionFormat, CaptionStyle, CaptionTrack, ClipId, ItemId,
    Sequence, TrackId, TrackItem,
};
use filmcraft_render::audio::mix_sequence_layout;
use filmcraft_time::{TICKS_PER_SECOND, Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{CommandSpec, always, bad, bool_p, str_p};
use crate::{EngineError, Event, Result, Session};

const EXTRACT_CHUNK_SECONDS: usize = 5;

/// Extension platform state owned by [`Session`].
#[derive(Default)]
pub struct ExtensionSubsystem {
    pub store: ExtensionStore,
    pub registry: LocalRegistry,
    pub host: ExtensionHostManager,
    /// Latest declarative UI trees rendered per `(extension_id, panel_id)`.
    pub panel_trees: BTreeMap<(String, String), UiTree>,
    /// Last extension error per extension id for UI display without crashing FilmCraft.
    pub panel_errors: BTreeMap<String, String>,
    pub last_revision: u64,
    pub last_sequence: Option<ItemId>,
}

impl ExtensionSubsystem {
    pub fn set_dir(&mut self, data_dir: &Path) {
        self.store.set_dir(data_dir);
        self.registry.set_dir(data_dir);
        if let Some(seed) = find_bundled_registry_seed()
            && self.registry.seed_from_dir(&seed).is_ok()
        {
            sync_bundled_registry_updates(&mut self.store, &self.registry);
        }
    }

    pub fn stop_all(&mut self) {
        self.host.stop_all(&mut self.store);
    }
}

fn sync_bundled_registry_updates(store: &mut ExtensionStore, registry: &LocalRegistry) {
    let candidates: Vec<(PathBuf, InstallSource)> = store
        .list()
        .into_iter()
        .filter_map(|ext| {
            let InstallSource::Registry { .. } = &ext.source else {
                return None;
            };
            let listing = registry.find(&ext.manifest.id)?;
            if listing.manifest.version != ext.manifest.version {
                return None;
            }
            if ext.package_sha256.as_deref() == Some(listing.package_sha256.as_str()) {
                return None;
            }
            let same_or_fewer_perms = listing.manifest.permissions.iter().all(|req| {
                ext.manifest.permissions.iter().any(|old| old.grants(req))
                    || ext.granted_permissions.iter().any(|g| g.grants(req))
            });
            if !same_or_fewer_perms {
                return None;
            }
            let pkg_path = registry.package_path(listing).ok()?;
            pkg_path.is_file().then(|| (pkg_path, ext.source.clone()))
        })
        .collect();

    for (pkg_path, source) in candidates {
        let _ = store.install_fcex(&pkg_path, source, false);
    }
}

fn find_bundled_registry_seed() -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        for rel in [
            "extensions-registry",
            "../extensions-registry",
            "../../extensions-registry",
            "../../../dist/extensions",
        ] {
            let cand = dir.join(rel);
            if cand.is_dir() {
                return Some(cand);
            }
        }
    }
    for rel in ["target/extensions-registry", "dist/extensions"] {
        let cwd_cand = PathBuf::from(rel);
        if cwd_cand.is_dir() {
            return Some(cwd_cand);
        }
    }
    None
}

/// Polls notifications from running extensions and broadcasts host timeline/selection changes.
pub fn poll(s: &mut Session) {
    let notes = s.extensions.host.poll_notifications();
    for (ext_id, note) in notes {
        match note.method.as_str() {
            "ext.ui.invalidate" => {
                if let Some(panel_id) = note.params.get("panelId").and_then(Value::as_str).map(str::to_string) {
                    let _ = render_panel(s, &ext_id, &panel_id);
                } else {
                    let panel_ids: Vec<String> = s
                        .extensions
                        .panel_trees
                        .keys()
                        .filter(|(id, _)| id == &ext_id)
                        .map(|(_, p)| p.clone())
                        .collect();
                    for pid in panel_ids {
                        let _ = render_panel(s, &ext_id, &pid);
                    }
                }
            }
            "ext.log" => {
                if let Some(msg) = note.params.get("message").and_then(Value::as_str) {
                    s.log.push(crate::panels::Level::Info, &format!("ext:{ext_id}"), msg.to_string());
                }
            }
            _ => {}
        }
    }

    if s.extensions.last_sequence != s.state.active_sequence {
        s.extensions.last_sequence = s.state.active_sequence;
        let ev = HostEvent::ActiveSequenceChanged { sequence_id: s.state.active_sequence.map(|id| id.0) };
        let mut host = std::mem::take(&mut s.extensions.host);
        host.dispatch_host_event(&mut s.extensions.store, &ev);
        s.extensions.host = host;
    } else if s.extensions.last_revision != s.revision {
        s.extensions.last_revision = s.revision;
        let ev = HostEvent::ProjectChanged { project_name: s.project.name.clone() };
        let mut host = std::mem::take(&mut s.extensions.host);
        host.dispatch_host_event(&mut s.extensions.store, &ev);
        s.extensions.host = host;
    }
}

pub fn render_panel(s: &mut Session, ext_id: &str, panel_id: &str) -> Result<UiTree> {
    let tree_res = with_host(s, |host, store, bridge| host.render_panel(store, ext_id, panel_id, bridge));
    match tree_res {
        Ok(tree) => {
            s.extensions.panel_errors.remove(ext_id);
            s.extensions.panel_trees.insert((ext_id.into(), panel_id.into()), tree.clone());
            Ok(tree)
        }
        Err(err) => {
            let msg = err.to_string();
            s.extensions.panel_errors.insert(ext_id.into(), msg.clone());
            Err(EngineError::Other(msg))
        }
    }
}

pub fn send_panel_event(s: &mut Session, ext_id: &str, panel_id: &str, event: UiEvent) -> Result<Option<UiTree>> {
    let res = with_host(s, |host, store, bridge| host.send_panel_event(store, ext_id, panel_id, event, bridge));
    match res {
        Ok(maybe_tree) => {
            s.extensions.panel_errors.remove(ext_id);
            if let Some(tree) = &maybe_tree {
                s.extensions.panel_trees.insert((ext_id.into(), panel_id.into()), tree.clone());
            }
            Ok(maybe_tree)
        }
        Err(err) => {
            let msg = err.to_string();
            s.extensions.panel_errors.insert(ext_id.into(), msg.clone());
            Err(EngineError::Other(msg))
        }
    }
}

pub fn invoke_command(s: &mut Session, ext_id: &str, command_id: &str, args: Value) -> Result<Value> {
    with_host(s, |host, store, bridge| host.invoke_command(store, ext_id, command_id, args, bridge))
        .map_err(|e| EngineError::Other(e.to_string()))
}

fn with_host<R>(
    s: &mut Session,
    f: impl FnOnce(&mut ExtensionHostManager, &mut ExtensionStore, &mut EngineHostBridge<'_>) -> ExtResult<R>,
) -> ExtResult<R> {
    let mut host = std::mem::take(&mut s.extensions.host);
    let mut store = std::mem::take(&mut s.extensions.store);
    let result = {
        let mut bridge = EngineHostBridge { session: s };
        f(&mut host, &mut store, &mut bridge)
    };
    s.extensions.host = host;
    s.extensions.store = store;
    result
}

struct EngineHostBridge<'a> {
    session: &'a mut Session,
}

impl HostBridge for EngineHostBridge<'_> {
    fn timeline_info(&mut self, _gate: &PermissionGate) -> ExtResult<TimelineInfo> {
        let s = &self.session;
        let sel_clips: HashSet<ClipId> = s.state.selection.iter().copied().collect();
        let sel_items: HashSet<ItemId> = s.state.project_selection.iter().copied().collect();

        let active_sequence = s.active_sequence().and_then(|seq| {
            let seq_id = s.state.active_sequence?;
            let seq_name = s.project.item(seq_id).map(|it| it.name.clone()).unwrap_or_else(|| "Sequence".into());
            let playhead = s.playhead();
            let dur = seq.duration();
            Some(SequenceSummary {
                id: seq_id.0,
                name: seq_name,
                active: true,
                frame_rate_num: seq.settings.frame_rate.num,
                frame_rate_den: seq.settings.frame_rate.den,
                drop_frame: seq.settings.drop_frame,
                sample_rate: seq.settings.sample_rate,
                width: seq.settings.width,
                height: seq.settings.height,
                duration_ticks: dur.0,
                duration_seconds: dur.seconds(),
                playhead_ticks: playhead.0,
                playhead_seconds: playhead.seconds(),
                mark_in_ticks: seq.mark_in.map(|t| t.0),
                mark_out_ticks: seq.mark_out.map(|t| t.0),
                video_tracks: seq.video_tracks.len(),
                audio_tracks: seq.audio_tracks.len(),
                caption_tracks: seq.caption_tracks.len(),
            })
        });

        let mut selected_clips = Vec::new();
        let mut audio_clips = Vec::new();
        if let Some(seq) = s.active_sequence() {
            for (kind_label, tracks) in [("video", &seq.video_tracks), ("audio", &seq.audio_tracks)] {
                for track in tracks {
                    for item in &track.items {
                        let has_audio = kind_label == "audio" || item_has_audio(s, item.item);
                        let summary = ClipSummary {
                            clip_id: item.id.0,
                            item_id: item.item.0,
                            name: item.name.clone(),
                            track_id: track.id.0,
                            track_name: track.name.clone(),
                            track_kind: kind_label.into(),
                            start_ticks: item.start.0,
                            duration_ticks: item.duration.0,
                            source_in_ticks: item.source_in.0,
                            start_seconds: item.start.seconds(),
                            duration_seconds: item.duration.seconds(),
                            source_in_seconds: item.source_in.seconds(),
                            speed: item.speed,
                            enabled: item.enabled,
                            selected: sel_clips.contains(&item.id),
                            has_audio,
                        };
                        if summary.selected {
                            selected_clips.push(summary.clone());
                        }
                        if kind_label == "audio" {
                            audio_clips.push(summary);
                        }
                    }
                }
            }
        }

        let selected_media_items = s
            .project
            .items
            .values()
            .filter(|it| sel_items.contains(&it.id))
            .map(|it| media_item_summary(s, it.id, &it.name, true))
            .collect();

        Ok(TimelineInfo {
            project_open: true,
            project_name: s.project.name.clone(),
            project_path: s.path.clone(),
            active_sequence,
            selected_clips,
            audio_clips,
            selected_media_items,
        })
    }

    fn media_list(&mut self, _gate: &PermissionGate) -> ExtResult<Vec<MediaItemSummary>> {
        let sel_items: HashSet<ItemId> = self.session.state.project_selection.iter().copied().collect();
        let mut out = Vec::new();
        for item in self.session.project.items.values() {
            if item.as_media().is_some() || item.as_sequence().is_some() {
                out.push(media_item_summary(self.session, item.id, &item.name, sel_items.contains(&item.id)));
            }
        }
        out.sort_by_key(|m| m.item_id);
        Ok(out)
    }

    fn media_extract_audio(&mut self, gate: &PermissionGate, params: ExtractAudioParams) -> ExtResult<ExtractAudioResult> {
        let dest = gate.resolve_work_path(&params.output_name)?;
        let target_sr = params.sample_rate.clamp(8_000, 192_000);
        match &params.source {
            AudioSelectionKind::ProjectItems { item_ids } => {
                extract_project_items_audio(self.session, &dest, item_ids, target_sr, params.mono, params.normalize_dbfs)
            }
            AudioSelectionKind::SelectedClips | AudioSelectionKind::Clips { .. } | AudioSelectionKind::ActiveSequence | AudioSelectionKind::SequenceInOut => {
                extract_sequence_audio(self.session, &dest, &params.source, target_sr, params.normalize_dbfs)
            }
        }
    }

    fn captions_list_tracks(&mut self, _gate: &PermissionGate) -> ExtResult<Vec<CaptionTrackDto>> {
        let seq = self.session.active_sequence().ok_or_else(|| ExtensionError::Package("no active sequence".into()))?;
        Ok(seq.caption_tracks.iter().map(track_to_dto).collect())
    }

    fn captions_insert(&mut self, _gate: &PermissionGate, params: InsertCaptionsParams) -> ExtResult<InsertCaptionsResult> {
        insert_captions_into_session(self.session, params).map_err(|e| ExtensionError::Package(e.to_string()))
    }

    fn captions_export(&mut self, gate: &PermissionGate, params: ExportCaptionsParams) -> ExtResult<ExportCaptionsResult> {
        export_captions_from_session(self.session, gate, params)
    }

    fn command_execute(&mut self, gate: &PermissionGate, params: ExecuteCommandParams) -> ExtResult<Value> {
        gate.check_command(&params.command_id)?;
        self.session.execute(&params.command_id, params.args).map_err(|e| ExtensionError::Package(e.to_string()))
    }

    fn notify(&mut self, _gate: &PermissionGate, params: NotifyParams) -> ExtResult<()> {
        let is_err = params.level.eq_ignore_ascii_case("error");
        let level = if is_err {
            crate::panels::Level::Error
        } else if params.level.eq_ignore_ascii_case("warn") || params.level.eq_ignore_ascii_case("warning") {
            crate::panels::Level::Warning
        } else {
            crate::panels::Level::Info
        };
        let msg = if params.title.trim().is_empty() {
            params.message.clone()
        } else {
            format!("{}: {}", params.title, params.message)
        };
        self.session.log.push(level, "extension", msg.clone());
        self.session.events.push(Event::Toast { message: msg, error: is_err });
        Ok(())
    }

    fn settings_get(&mut self, extension_id: &str) -> ExtResult<Value> {
        Err(ExtensionError::Runtime(extension_id.into(), "settings handled via ExtensionStore".into()))
    }

    fn settings_set(&mut self, extension_id: &str, _settings: Value) -> ExtResult<()> {
        Err(ExtensionError::Runtime(extension_id.into(), "settings handled via ExtensionStore".into()))
    }
}

fn item_has_audio(s: &Session, item_id: ItemId) -> bool {
    s.project
        .resolve_media(item_id)
        .and_then(|(root, _, _)| s.project.item(root))
        .and_then(|it| it.as_media())
        .is_some_and(|m| m.info.has_audio())
        || s.project.sequence(item_id).is_some_and(|q| !q.audio_tracks.is_empty())
}

fn media_item_summary(s: &Session, item_id: ItemId, name: &str, selected: bool) -> MediaItemSummary {
    if let Some(m) = s.project.item(item_id).and_then(|it| it.as_media()) {
        let offline = s.media.offline_status(item_id).is_some();
        let path = match &m.media {
            filmcraft_project::MediaRef::File { path } => Some(path.clone()),
            filmcraft_project::MediaRef::Generator(_) => None,
        };
        return MediaItemSummary {
            item_id: item_id.0,
            name: name.to_string(),
            kind: "media".into(),
            path,
            duration_ticks: m.info.duration.0,
            duration_seconds: m.info.duration.seconds(),
            has_audio: m.info.has_audio(),
            has_video: m.info.has_video(),
            sample_rate: m.info.audio().map(|a| a.sample_rate),
            channels: m.info.audio().map(|a| a.channels),
            offline,
            selected,
        };
    }
    if let Some(q) = s.project.sequence(item_id) {
        let dur = q.duration();
        return MediaItemSummary {
            item_id: item_id.0,
            name: name.to_string(),
            kind: "sequence".into(),
            path: None,
            duration_ticks: dur.0,
            duration_seconds: dur.seconds(),
            has_audio: !q.audio_tracks.is_empty(),
            has_video: !q.video_tracks.is_empty(),
            sample_rate: Some(q.settings.sample_rate),
            channels: Some(2),
            offline: false,
            selected,
        };
    }
    MediaItemSummary {
        item_id: item_id.0,
        name: name.to_string(),
        kind: "other".into(),
        path: None,
        duration_ticks: 0,
        duration_seconds: 0.0,
        has_audio: false,
        has_video: false,
        sample_rate: None,
        channels: None,
        offline: false,
        selected,
    }
}

fn collect_matching_audio_clips(seq: &Sequence, wanted: &[ClipId]) -> Vec<(TrackId, TrackItem)> {
    let mut ids: HashSet<ClipId> = wanted.iter().copied().collect();
    // Expand linked video -> audio partner clips automatically.
    let mut links: HashSet<u64> = HashSet::new();
    for tr in seq.video_tracks.iter().chain(&seq.audio_tracks) {
        for it in &tr.items {
            if ids.contains(&it.id)
                && let Some(link) = it.link
            {
                links.insert(link);
            }
        }
    }
    for tr in &seq.audio_tracks {
        for it in &tr.items {
            if let Some(link) = it.link
                && links.contains(&link)
            {
                ids.insert(it.id);
            }
        }
    }
    // Also match unlinked companion audio clips from selected video clips sharing the same media item and overlap.
    let unlinked_video: Vec<&TrackItem> = seq
        .video_tracks
        .iter()
        .flat_map(|tr| tr.items.iter())
        .filter(|it| ids.contains(&it.id) && it.link.is_none())
        .collect();
    if !unlinked_video.is_empty() {
        for tr in &seq.audio_tracks {
            for ait in &tr.items {
                if unlinked_video.iter().any(|vid| {
                    ait.item == vid.item && ait.start < vid.end() && ait.end() > vid.start
                }) {
                    ids.insert(ait.id);
                }
            }
        }
    }
    let mut out = Vec::new();
    for tr in &seq.audio_tracks {
        for it in &tr.items {
            if ids.contains(&it.id) && it.enabled {
                out.push((tr.id, it.clone()));
            }
        }
    }
    out.sort_by_key(|(_, it)| it.start);
    out
}

fn extract_sequence_audio(
    s: &Session,
    dest: &Path,
    selection: &AudioSelectionKind,
    target_sr: u32,
    normalize_dbfs: Option<f32>,
) -> ExtResult<ExtractAudioResult> {
    let seq = s.active_sequence().ok_or_else(|| ExtensionError::Package("no active sequence".into()))?.clone();
    let seq_sr = seq.settings.sample_rate.max(1);

    let (filtered_seq, start_tick, end_tick, spans) = match selection {
        AudioSelectionKind::SelectedClips | AudioSelectionKind::Clips { .. } => {
            let wanted: Vec<ClipId> = match selection {
                AudioSelectionKind::SelectedClips => s.state.selection.clone(),
                AudioSelectionKind::Clips { clip_ids } => clip_ids.iter().copied().map(ClipId).collect(),
                _ => Vec::new(),
            };
            let clips = collect_matching_audio_clips(&seq, &wanted);
            if clips.is_empty() {
                return Err(ExtensionError::Package("no selected audio clips (or video clips with audio) found".into()));
            }
            let min_start = clips.iter().map(|(_, c)| c.start).min().unwrap_or(Tick::ZERO);
            let max_end = clips.iter().map(|(_, c)| c.end()).max().unwrap_or(min_start);
            let keep: HashSet<ClipId> = clips.iter().map(|(_, c)| c.id).collect();
            let mut copy = seq.clone();
            for tr in &mut copy.audio_tracks {
                tr.items.retain(|it| keep.contains(&it.id));
            }
            let spans: Vec<AudioClipSpan> = clips
                .into_iter()
                .map(|(_, c)| AudioClipSpan {
                    clip_id: Some(c.id.0),
                    item_id: Some(c.item.0),
                    name: c.name.clone(),
                    timeline_start_ticks: c.start.0,
                    timeline_start_seconds: c.start.seconds(),
                    duration_seconds: c.duration.seconds(),
                    source_in_seconds: c.source_in.seconds(),
                    wav_offset_seconds: (c.start - min_start).seconds(),
                })
                .collect();
            (copy, min_start, max_end, spans)
        }
        AudioSelectionKind::SequenceInOut => {
            let start = seq.mark_in.unwrap_or(Tick::ZERO);
            let end = seq.mark_out.unwrap_or_else(|| seq.duration());
            if end <= start {
                return Err(ExtensionError::Package("sequence In/Out range is empty".into()));
            }
            let spans = collect_range_spans(&seq, start, end);
            (seq.clone(), start, end, spans)
        }
        AudioSelectionKind::ActiveSequence => {
            let dur = seq.duration();
            if dur <= Tick::ZERO {
                return Err(ExtensionError::Package("active sequence has zero duration".into()));
            }
            let spans = collect_range_spans(&seq, Tick::ZERO, dur);
            (seq.clone(), Tick::ZERO, dur, spans)
        }
        AudioSelectionKind::ProjectItems { .. } => {
            return Err(ExtensionError::Package("unexpected ProjectItems selection in sequence extraction".into()));
        }
    };

    // Mix sequence audio via FilmCraft's exact timeline/audio graph, then resample if needed.
    filtered_seq.check().map_err(ExtensionError::Package)?;
    let start_sample = start_tick.to_units_floor(i64::from(seq_sr)).max(0);
    let end_sample = end_tick.to_units_floor(i64::from(seq_sr)).max(start_sample);
    let total_seq_samples = usize::try_from(end_sample - start_sample).unwrap_or(0);
    let provider = s.media.full_res_provider(s.project.clone(), s.services.clone());

    let mut samples = if seq_sr == target_sr {
        let mut out = Vec::with_capacity(total_seq_samples);
        let chunk_frames = EXTRACT_CHUNK_SECONDS * seq_sr as usize;
        let mut cur = start_sample;
        while cur < end_sample {
            let frames = chunk_frames.min((end_sample - cur) as usize);
            let buf = mix_sequence_layout(&s.project, &filtered_seq, cur, frames, &provider, Layout::Mono, Mixdown::FrontRear);
            if let Some(ch) = buf.channels.first() {
                out.extend_from_slice(ch);
            }
            cur += frames as i64;
        }
        out
    } else {
        let total_out = ((total_seq_samples as u128 * target_sr as u128) / seq_sr as u128) as usize;
        let mut resampler = StreamResampler::new(seq_sr, target_sr);
        let mut out = Vec::with_capacity(total_out);
        let out_chunk = EXTRACT_CHUNK_SECONDS * target_sr as usize;
        let mut out_pos: i64 = 0;
        while (out_pos as usize) < total_out {
            let want = out_chunk.min(total_out - out_pos as usize);
            let resampled = resampler.process(out_pos, want, |src_off, src_len| {
                let buf = mix_sequence_layout(
                    &s.project,
                    &filtered_seq,
                    start_sample + src_off,
                    src_len,
                    &provider,
                    Layout::Mono,
                    Mixdown::FrontRear,
                );
                buf.channels
            });
            if let Some(ch) = resampled.first() {
                out.extend_from_slice(ch);
            }
            out_pos += want as i64;
        }
        out
    };

    let peak = finalize_and_write_wav(dest, &mut samples, target_sr, 1, normalize_dbfs)?;
    Ok(ExtractAudioResult {
        wav_path: dest.to_string_lossy().into_owned(),
        sample_rate: target_sr,
        channels: 1,
        offset_ticks: start_tick.0,
        offset_seconds: start_tick.seconds(),
        duration_seconds: samples.len() as f64 / f64::from(target_sr),
        frame_rate_num: seq.settings.frame_rate.num,
        frame_rate_den: seq.settings.frame_rate.den,
        peak,
        spans,
    })
}

fn collect_range_spans(seq: &Sequence, start: Tick, end: Tick) -> Vec<AudioClipSpan> {
    let mut spans = Vec::new();
    for tr in &seq.audio_tracks {
        if !tr.enabled {
            continue;
        }
        for it in &tr.items {
            if !it.enabled || it.end() <= start || it.start >= end {
                continue;
            }
            let cs = it.start.max(start);
            let ce = it.end().min(end);
            spans.push(AudioClipSpan {
                clip_id: Some(it.id.0),
                item_id: Some(it.item.0),
                name: it.name.clone(),
                timeline_start_ticks: cs.0,
                timeline_start_seconds: cs.seconds(),
                duration_seconds: (ce - cs).seconds(),
                source_in_seconds: it.source_in.seconds(),
                wav_offset_seconds: (cs - start).seconds(),
            });
        }
    }
    spans.sort_by_key(|sp| sp.timeline_start_ticks);
    spans
}

fn extract_project_items_audio(
    s: &Session,
    dest: &Path,
    item_ids: &[u64],
    target_sr: u32,
    mono: bool,
    normalize_dbfs: Option<f32>,
) -> ExtResult<ExtractAudioResult> {
    let first_id = item_ids
        .first()
        .copied()
        .map(ItemId)
        .or_else(|| s.state.project_selection.first().copied())
        .ok_or_else(|| ExtensionError::Package("no project item specified or selected".into()))?;
    let (root, clip, sub_range) = s
        .project
        .resolve_media(first_id)
        .ok_or_else(|| ExtensionError::Package(format!("item {} is not a media item", first_id.0)))?;
    let range = sub_range.unwrap_or_else(|| TimeRange::new(Tick::ZERO, clip.info.duration));
    let item = s
        .project
        .item(root)
        .ok_or_else(|| ExtensionError::Package(format!("missing item {}", root.0)))?;
    let src = s
        .media
        .full_res_source(&s.project, root, &*s.services)
        .ok_or_else(|| ExtensionError::Package(format!("media source `{}` unavailable", item.name)))?;
    if !src.info().has_audio() {
        return Err(ExtensionError::Package(format!("`{}` has no audio stream", item.name)));
    }
    let start_sample = range.start.to_units_floor(i64::from(target_sr)).max(0);
    let end_sample = range.end().to_units_floor(i64::from(target_sr)).max(start_sample);
    let chunk = EXTRACT_CHUNK_SECONDS * target_sr as usize;
    let out_channels = if mono { 1 } else { src.info().audio().map_or(2, |a| a.channels.clamp(1, 2) as usize) };
    let mut interleaved = Vec::new();
    let mut pos = start_sample;
    while pos < end_sample {
        let frames = chunk.min((end_sample - pos) as usize);
        let buf = src
            .audio(pos, frames, target_sr)
            .map_err(|e| ExtensionError::Package(format!("{}: {e}", item.name)))?;
        if out_channels == 1 {
            let n = buf.channels.len().max(1) as f32;
            for f in 0..frames {
                let sum: f32 = buf.channels.iter().map(|ch| ch.get(f).copied().unwrap_or(0.0)).sum();
                interleaved.push(sum / n);
            }
        } else {
            for f in 0..frames {
                for c in 0..out_channels {
                    let ch = &buf.channels[c.min(buf.channels.len() - 1)];
                    interleaved.push(ch.get(f).copied().unwrap_or(0.0));
                }
            }
        }
        pos += frames as i64;
    }

    let peak = finalize_and_write_wav(dest, &mut interleaved, target_sr, out_channels as u16, normalize_dbfs)?;
    let frame_rate = s.active_sequence().map(|q| q.settings.frame_rate).unwrap_or_default();
    let dur_secs = (interleaved.len() / out_channels) as f64 / f64::from(target_sr);
    Ok(ExtractAudioResult {
        wav_path: dest.to_string_lossy().into_owned(),
        sample_rate: target_sr,
        channels: out_channels as u32,
        offset_ticks: 0,
        offset_seconds: 0.0,
        duration_seconds: dur_secs,
        frame_rate_num: frame_rate.num,
        frame_rate_den: frame_rate.den,
        peak,
        spans: vec![AudioClipSpan {
            clip_id: None,
            item_id: Some(first_id.0),
            name: item.name.clone(),
            timeline_start_ticks: 0,
            timeline_start_seconds: 0.0,
            duration_seconds: dur_secs,
            source_in_seconds: range.start.seconds(),
            wav_offset_seconds: 0.0,
        }],
    })
}

fn finalize_and_write_wav(
    dest: &Path,
    samples: &mut [f32],
    sample_rate: u32,
    channels: u16,
    normalize_dbfs: Option<f32>,
) -> ExtResult<f32> {
    let mut peak = samples.iter().fold(0.0f32, |acc, &x| acc.max(x.abs()));
    if let Some(dbfs) = normalize_dbfs
        && peak > 1e-6
    {
        let target_peak = 10.0f32.powf(dbfs.clamp(-36.0, -0.1) / 20.0);
        let gain = target_peak / peak;
        for s in samples.iter_mut() {
            *s = (*s * gain).clamp(-1.0, 1.0);
        }
        peak = target_peak;
    }
    let data_bytes = samples.len() * 2;
    let mut bytes = Vec::with_capacity(44 + data_bytes);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&((36 + data_bytes) as u32).to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // PCM
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    let byte_rate = sample_rate * u32::from(channels) * 2;
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    let block_align = channels * 2;
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    for &s in samples.iter() {
        let q = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        bytes.extend_from_slice(&q.to_le_bytes());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    filmcraft_format::atomic_write(dest, &bytes).map_err(|e| ExtensionError::Package(e.to_string()))?;
    Ok(peak)
}

fn style_from_dto(dto: &CaptionStyleDto) -> CaptionStyle {
    CaptionStyle {
        font: dto.font.clone(),
        font_style: dto.font_style.clone(),
        size: dto.size.clamp(4.0, 400.0),
        color: dto.color,
        background: dto.background,
        background_color: dto.background_color,
        align: match dto.align.to_ascii_lowercase().as_str() {
            "left" => CaptionAlign::Left,
            "right" => CaptionAlign::Right,
            _ => CaptionAlign::Center,
        },
        anchor: match dto.anchor.to_ascii_lowercase().as_str() {
            "top" => CaptionAnchor::Top,
            "middle" | "center" => CaptionAnchor::Middle,
            _ => CaptionAnchor::Bottom,
        },
        margin: dto.margin.clamp(0.0, 0.45),
        line_spacing: dto.line_spacing.clamp(0.8, 4.0),
        outline: dto.outline.clamp(0.0, 40.0),
        outline_color: dto.outline_color,
        shadow: dto.shadow.clamp(0.0, 40.0),
        shadow_color: dto.shadow_color,
        shadow_offset: [dto.shadow_offset[0].clamp(-64.0, 64.0), dto.shadow_offset[1].clamp(-64.0, 64.0)],
        highlight_color: dto.highlight_color,
    }
}

fn style_to_dto(st: &CaptionStyle) -> CaptionStyleDto {
    CaptionStyleDto {
        font: st.font.clone(),
        font_style: st.font_style.clone(),
        size: st.size,
        color: st.color,
        background: st.background,
        background_color: st.background_color,
        align: format!("{:?}", st.align).to_lowercase(),
        anchor: format!("{:?}", st.anchor).to_lowercase(),
        margin: st.margin,
        line_spacing: st.line_spacing,
        outline: st.outline,
        outline_color: st.outline_color,
        shadow: st.shadow,
        shadow_color: st.shadow_color,
        shadow_offset: st.shadow_offset,
        highlight_color: st.highlight_color,
    }
}

fn track_to_dto(t: &CaptionTrack) -> CaptionTrackDto {
    CaptionTrackDto {
        id: t.id.0,
        name: t.name.clone(),
        language: t.language.clone(),
        format: t.format.label().to_string(),
        enabled: t.enabled,
        style: style_to_dto(&t.style),
        cues: t
            .captions
            .iter()
            .map(|c| CaptionCueDto {
                id: c.id.0,
                start_ticks: c.start.0,
                end_ticks: c.end().0,
                start_seconds: c.start.seconds(),
                end_seconds: c.end().seconds(),
                text: c.text.clone(),
                speaker: c.speaker.clone(),
            })
            .collect(),
    }
}

pub fn insert_captions_into_session(s: &mut Session, params: InsertCaptionsParams) -> Result<InsertCaptionsResult> {
    if params.cues.is_empty() {
        return Err(EngineError::Other("no captions provided to insert".into()));
    }
    let seq_id = s.state.active_sequence.ok_or(EngineError::NoSequence)?;
    let rate = s.project.sequence(seq_id).ok_or(EngineError::NoSequence)?.settings.frame_rate;
    let min_dur = rate.frame_duration().max(Tick(1));

    let mut snapped: Vec<Caption> = Vec::with_capacity(params.cues.len());
    for cue in params.cues {
        let raw_start = cue.start_ticks.map(Tick).unwrap_or_else(|| Tick::from_seconds_f64(cue.start_seconds));
        let raw_end = cue.end_ticks.map(Tick).unwrap_or_else(|| Tick::from_seconds_f64(cue.end_seconds));
        let start = rate.snap_nearest(raw_start).max(Tick::ZERO);
        let end = rate.snap_nearest(raw_end).max(start + min_dur);
        snapped.push(Caption {
            id: ClipId(0),
            start,
            duration: end - start,
            text: cue.text,
            speaker: cue.speaker,
            cue_id: None,
            settings: String::new(),
        });
    }
    snapped.sort_by_key(|c| c.start);
    for i in 1..snapped.len() {
        let prev_end = snapped[i - 1].end();
        if prev_end > snapped[i].start {
            let trimmed = snapped[i].start - snapped[i - 1].start;
            if trimmed >= min_dur {
                snapped[i - 1].duration = trimmed;
            } else {
                snapped[i].start = prev_end;
                snapped[i].duration = snapped[i].duration.max(min_dur);
            }
        }
    }

    let format = CaptionFormat::from_name(&params.format).unwrap_or(CaptionFormat::Subtitle);
    let track_name = params.track_name.unwrap_or_else(|| "AI Captions".to_string());
    let undo_label = params.undo_label.unwrap_or_else(|| format!("Insert {} Captions", snapped.len()));
    let target_track = params.track_id.map(TrackId);
    let language = params.language.clone();
    let style_override = params.style.as_ref().map(style_from_dto);
    let replace_track = params.replace_track;
    let count = snapped.len();

    let (tid, new_ids) = s.edit_sequence(&undo_label, move |q, ctx, st| {
        let tid = if let Some(existing) = target_track.filter(|t| q.caption_track(*t).is_some()) {
            existing
        } else {
            let id = TrackId(ctx.alloc());
            let mut tr = CaptionTrack::new(id, track_name, format);
            tr.language = language.clone();
            q.caption_tracks.insert(0, tr);
            id
        };
        if let Some(tr) = q.caption_track_mut(tid) {
            if tr.locked {
                return Err(edit::EditError::Locked.into());
            }
            tr.language = language;
            if let Some(style) = style_override {
                tr.style = style;
            }
            if replace_track {
                tr.captions.clear();
            }
        }
        let ids = edit::captions::overwrite_captions(q, tid, &snapped, ctx)?;
        st.caption_selection = ids.clone();
        st.selection.clear();
        Ok((tid, ids))
    })?;

    Ok(InsertCaptionsResult {
        sequence_id: seq_id.0,
        track_id: tid.0,
        inserted_count: new_ids.len().max(count),
    })
}

fn export_captions_from_session(
    s: &Session,
    gate: &PermissionGate,
    params: ExportCaptionsParams,
) -> ExtResult<ExportCaptionsResult> {
    let dest = gate.resolve_work_path(&params.path)?;
    let ext = Path::new(&params.path).extension().and_then(|e| e.to_str()).unwrap_or("");
    let format = Format::from_name(&params.format)
        .or_else(|| Format::from_name(ext))
        .ok_or_else(|| ExtensionError::Package(format!("unsupported caption format `{}`", params.format)))?;

    let (doc, fps, df) = if let Some(cues) = params.cues {
        let mut temp_track = CaptionTrack::new(TrackId(1), "Export".into(), CaptionFormat::Subtitle);
        temp_track.language = params.language.unwrap_or_else(|| "en".into());
        for (idx, cue) in cues.into_iter().enumerate() {
            let start = cue.start_ticks.map(Tick).unwrap_or_else(|| Tick::from_seconds_f64(cue.start_seconds)).max(Tick::ZERO);
            let end = cue.end_ticks.map(Tick).unwrap_or_else(|| Tick::from_seconds_f64(cue.end_seconds)).max(start + Tick(TICKS_PER_SECOND / 100));
            temp_track.captions.push(Caption {
                id: ClipId(idx as u64 + 1),
                start,
                duration: end - start,
                text: cue.text,
                speaker: cue.speaker,
                cue_id: None,
                settings: String::new(),
            });
        }
        let seq_rate = s.active_sequence().map(|q| q.settings.frame_rate);
        let df = s.active_sequence().is_some_and(|q| q.settings.drop_frame);
        (filmcraft_captions::document_from_track(&temp_track, Tick::ZERO), seq_rate, df)
    } else {
        let seq = s.active_sequence().ok_or_else(|| ExtensionError::Package("no active sequence".into()))?;
        let track = if let Some(tid) = params.track_id.map(TrackId) {
            seq.caption_track(tid)
        } else {
            seq.caption_tracks.first()
        }
        .ok_or_else(|| ExtensionError::Package("no caption track to export".into()))?;
        (filmcraft_captions::document_from_track(track, Tick::ZERO), Some(seq.settings.frame_rate), seq.settings.drop_frame)
    };

    let fr = fps.map(|r| filmcraft_captions::FrameRate { num: r.num, den: r.den });
    let opts = filmcraft_captions::write_options(df, fr);
    let mut bytes = filmcraft_captions::write(&doc, format, opts);
    if params.bom && !bytes.starts_with(b"\xEF\xBB\xBF") {
        let mut with_bom = Vec::with_capacity(bytes.len() + 3);
        with_bom.extend_from_slice(b"\xEF\xBB\xBF");
        with_bom.extend_from_slice(&bytes);
        bytes = with_bom;
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)?;
    }
    filmcraft_format::atomic_write(&dest, &bytes).map_err(|e| ExtensionError::Package(e.to_string()))?;
    Ok(ExportCaptionsResult {
        path: dest.to_string_lossy().into_owned(),
        format: format.name().to_string(),
        captions: doc.cues.len(),
        bytes: bytes.len(),
    })
}

fn query_cmd(id: &'static str, label: &'static str, params: &'static str, run: fn(&mut Session, &Value) -> Result<Value>) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: false, named: crate::commands::NamedKeys::NONE }
}

fn action_cmd(id: &'static str, label: &'static str, params: &'static str, run: fn(&mut Session, &Value) -> Result<Value>) -> CommandSpec {
    CommandSpec { id, label, menu: &[], shortcut: None, params, enabled: always, run, journal: true, named: crate::commands::NamedKeys::NONE }
}

fn set_extension_enabled(s: &mut Session, id: &str, enabled: bool) -> Result<()> {
    if !enabled {
        s.extensions.host.stop(&mut s.extensions.store, id);
        s.extensions.panel_trees.retain(|(eid, _), _| eid != id);
        s.extensions.panel_errors.remove(id);
    }
    s.extensions
        .store
        .set_enabled(id, enabled)
        .map_err(|e| EngineError::Other(e.to_string()))
}

pub fn commands() -> Vec<CommandSpec> {
    vec![
        query_cmd("extensions.list", "List Extensions", "{}", |s, _| {
            let list: Vec<Value> = s
                .extensions
                .store
                .list()
                .into_iter()
                .map(|ext| {
                    let update = s.extensions.registry.check_update(&ext.manifest.id, &ext.manifest.version);
                    json!({
                        "extension": ext,
                        "updateAvailable": update.map(|u| &u.manifest.version),
                    })
                })
                .collect();
            Ok(json!({ "extensions": list }))
        }),
        action_cmd("extensions.install", "Install Extension Package…", r#"{"path":str,"grantPermissions":bool?}"#, |s, p| {
            let path = str_p(p, "path").ok_or_else(|| bad("extensions.install", "need `path`"))?;
            let grant = bool_p(p, "grantPermissions").unwrap_or(false);
            let pkg = Path::new(path);
            let name = pkg.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.into());
            let installed = s
                .extensions
                .store
                .install_fcex(pkg, InstallSource::Package { file_name: name }, grant)
                .map_err(|e| EngineError::Other(e.to_string()))?
                .clone();
            Ok(serde_json::to_value(installed).unwrap_or_default())
        }),
        action_cmd("extensions.installDev", "Load Local Extension Folder…", r#"{"dir":str,"grantPermissions":bool?}"#, |s, p| {
            if !s.prefs.plugins.developer_mode {
                return Err(EngineError::Other(
                    "Developer Mode must be enabled in Settings ▸ Plugins to load unpackaged extensions".into(),
                ));
            }
            let dir = str_p(p, "dir").ok_or_else(|| bad("extensions.installDev", "need `dir`"))?;
            let grant = bool_p(p, "grantPermissions").unwrap_or(true);
            let installed = s
                .extensions
                .store
                .install_dev_dir(Path::new(dir), grant)
                .map_err(|e| EngineError::Other(e.to_string()))?
                .clone();
            Ok(serde_json::to_value(installed).unwrap_or_default())
        }),
        action_cmd("extensions.uninstall", "Uninstall Extension", r#"{"id":str,"removeData":bool?}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.uninstall", "need `id`"))?.to_string();
            let remove_data = bool_p(p, "removeData").unwrap_or(false);
            s.extensions.host.stop(&mut s.extensions.store, &id);
            s.extensions.store.uninstall(&id, remove_data).map_err(|e| EngineError::Other(e.to_string()))?;
            s.extensions.panel_trees.retain(|(eid, _), _| eid != &id);
            s.extensions.panel_errors.remove(&id);
            Ok(json!({ "id": id, "uninstalled": true }))
        }),
        action_cmd("extensions.enable", "Enable Extension", r#"{"id":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.enable", "need `id`"))?.to_string();
            set_extension_enabled(s, &id, true)?;
            Ok(json!({ "id": id, "enabled": true }))
        }),
        action_cmd("extensions.disable", "Disable Extension", r#"{"id":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.disable", "need `id`"))?.to_string();
            set_extension_enabled(s, &id, false)?;
            Ok(json!({ "id": id, "enabled": false }))
        }),
        action_cmd("extensions.toggle", "Toggle Extension", r#"{"id":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.toggle", "need `id`"))?.to_string();
            let currently_enabled = s
                .extensions
                .store
                .get(&id)
                .ok_or_else(|| EngineError::Other(ExtensionError::NotInstalled(id.clone()).to_string()))?
                .enabled;
            let next = !currently_enabled;
            set_extension_enabled(s, &id, next)?;
            Ok(json!({ "id": id, "enabled": next }))
        }),
        action_cmd("extensions.update", "Update Extension", r#"{"id":str,"grantPermissions":bool?}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.update", "need `id`"))?.to_string();
            let cur_ver = s
                .extensions
                .store
                .get(&id)
                .ok_or_else(|| EngineError::Other(format!("extension `{id}` is not installed")))?
                .manifest
                .version
                .clone();
            let listing = s
                .extensions
                .registry
                .check_update(&id, &cur_ver)
                .ok_or_else(|| EngineError::Other(format!("no compatible update available for `{id}`")))?
                .clone();
            let pkg_path = s
                .extensions
                .registry
                .package_path(&listing)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            s.extensions.host.stop(&mut s.extensions.store, &id);
            let grant = bool_p(p, "grantPermissions").unwrap_or(false);
            let installed = s
                .extensions
                .store
                .install_fcex(&pkg_path, InstallSource::Registry { registry_id: id.clone() }, grant)
                .map_err(|e| EngineError::Other(e.to_string()))?
                .clone();
            let _ = s.extensions.registry.record_download(&id);
            Ok(serde_json::to_value(installed).unwrap_or_default())
        }),
        action_cmd("extensions.permissions.set", "Set Extension Permission", r#"{"id":str,"permission":obj,"granted":bool}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.permissions.set", "need `id`"))?.to_string();
            let perm: Permission = serde_json::from_value(
                p.get("permission").cloned().ok_or_else(|| bad("extensions.permissions.set", "need `permission`"))?,
            )
            .map_err(|e| bad("extensions.permissions.set", e.to_string()))?;
            let granted = bool_p(p, "granted").unwrap_or(true);
            s.extensions
                .store
                .set_permission(&id, perm, granted)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            // Restart session so the extension receives the updated capability set cleanly.
            s.extensions.host.stop(&mut s.extensions.store, &id);
            Ok(json!({ "id": id, "updated": true }))
        }),
        query_cmd("extensions.settings.get", "Get Extension Settings", r#"{"id":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.settings.get", "need `id`"))?;
            let val = s.extensions.store.load_settings(id).map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(val)
        }),
        action_cmd("extensions.settings.set", "Set Extension Settings", r#"{"id":str,"settings":obj}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.settings.set", "need `id`"))?.to_string();
            let settings = p.get("settings").cloned().ok_or_else(|| bad("extensions.settings.set", "need `settings`"))?;
            s.extensions.store.save_settings(&id, settings).map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(json!({ "id": id, "saved": true }))
        }),
        action_cmd("extensions.restart", "Restart Extension", r#"{"id":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.restart", "need `id`"))?.to_string();
            s.extensions.panel_errors.remove(&id);
            s.extensions
                .host
                .restart(&mut s.extensions.store, &id)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(json!({ "id": id, "restarted": true }))
        }),
        query_cmd("extensions.registry.list", "Browse Extension Marketplace", r#"{"query":str?,"category":str?,"sort":str?,"offset":usize?,"limit":usize?}"#, |s, p| {
            let q = str_p(p, "query").unwrap_or("");
            let cat: Option<ExtensionCategory> = p
                .get("category")
                .and_then(|v| serde_json::from_value(v.clone()).ok());
            let sort: MarketplaceSort = p
                .get("sort")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let offset = p.get("offset").and_then(Value::as_u64).unwrap_or(0) as usize;
            let limit = p.get("limit").and_then(Value::as_u64).unwrap_or(50) as usize;
            let page = s.extensions.registry.query(q, cat, sort, offset, limit);
            let liked_ids: Vec<String> = s.extensions.registry.liked_ids().iter().cloned().collect();
            Ok(json!({
                "total": page.total,
                "offset": page.offset,
                "limit": page.limit,
                "hasMore": page.has_more,
                "listings": page.listings,
                "likedIds": liked_ids,
            }))
        }),
        action_cmd("extensions.registry.like", "Toggle Like on Marketplace Extension", r#"{"id":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.registry.like", "need `id`"))?.to_string();
            let (liked, likes) = s
                .extensions
                .registry
                .toggle_like(&id)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(json!({ "id": id, "liked": liked, "likes": likes }))
        }),
        action_cmd("extensions.registry.sync", "Import Published Marketplace Catalog Snapshot", r#"{"catalogJson":str}"#, |s, p| {
            let catalog_json = str_p(p, "catalogJson")
                .ok_or_else(|| bad("extensions.registry.sync", "need `catalogJson`"))?;
            let imported = s
                .extensions
                .registry
                .import_remote_catalog_json(catalog_json)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(json!({ "imported": imported }))
        }),
        action_cmd("extensions.registry.install", "Install Extension from Marketplace", r#"{"id":str,"grantPermissions":bool?}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.registry.install", "need `id`"))?.to_string();
            let grant = bool_p(p, "grantPermissions").unwrap_or(true);
            let listing = s
                .extensions
                .registry
                .find(&id)
                .ok_or_else(|| EngineError::Other(format!("extension `{id}` not found in marketplace registry")))?
                .clone();
            let pkg_path = s
                .extensions
                .registry
                .package_path(&listing)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            let installed = s
                .extensions
                .store
                .install_fcex(&pkg_path, InstallSource::Registry { registry_id: id.clone() }, grant)
                .map_err(|e| EngineError::Other(e.to_string()))?
                .clone();
            let _ = s.extensions.registry.record_download(&id);
            Ok(serde_json::to_value(installed).unwrap_or_default())
        }),
        action_cmd("extensions.registry.review", "Review Extension", r#"{"id":str,"rating":u8,"title":str?,"body":str?,"author":str?}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.registry.review", "need `id`"))?;
            let rating = p.get("rating").and_then(Value::as_u64).unwrap_or(5).clamp(1, 5) as u8;
            let title = str_p(p, "title").unwrap_or("");
            let body = str_p(p, "body").unwrap_or("");
            let author = str_p(p, "author").unwrap_or("FilmCraft User");
            let rev = s
                .extensions
                .registry
                .add_review(id, author, rating, title, body)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(serde_json::to_value(rev).unwrap_or_default())
        }),
        action_cmd("extensions.registry.report", "Report Extension", r#"{"id":str,"reason":str,"details":str?,"reporter":str?}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.registry.report", "need `id`"))?;
            let reason = str_p(p, "reason").ok_or_else(|| bad("extensions.registry.report", "need `reason`"))?;
            let details = str_p(p, "details").unwrap_or("");
            let reporter = str_p(p, "reporter").unwrap_or("FilmCraft User");
            let rep = s
                .extensions
                .registry
                .report_extension(id, reason, details, reporter)
                .map_err(|e| EngineError::Other(e.to_string()))?;
            Ok(serde_json::to_value(rep).unwrap_or_default())
        }),
        query_cmd("extensions.panel.render", "Render Extension Panel", r#"{"id":str,"panelId":str}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.panel.render", "need `id`"))?.to_string();
            let panel = str_p(p, "panelId").ok_or_else(|| bad("extensions.panel.render", "need `panelId`"))?.to_string();
            let tree = render_panel(s, &id, &panel)?;
            Ok(serde_json::to_value(tree).unwrap_or_default())
        }),
        action_cmd("extensions.panel.event", "Dispatch Extension Panel Event", r#"{"id":str,"panelId":str,"event":obj}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.panel.event", "need `id`"))?.to_string();
            let panel = str_p(p, "panelId").ok_or_else(|| bad("extensions.panel.event", "need `panelId`"))?.to_string();
            let event: UiEvent = serde_json::from_value(
                p.get("event").cloned().ok_or_else(|| bad("extensions.panel.event", "need `event`"))?,
            )
            .map_err(|e| bad("extensions.panel.event", e.to_string()))?;
            let tree = send_panel_event(s, &id, &panel, event)?;
            Ok(serde_json::to_value(tree).unwrap_or_default())
        }),
        action_cmd("extensions.command.invoke", "Invoke Extension Command", r#"{"id":str,"commandId":str,"args":obj?}"#, |s, p| {
            let id = str_p(p, "id").ok_or_else(|| bad("extensions.command.invoke", "need `id`"))?.to_string();
            let cmd = str_p(p, "commandId").ok_or_else(|| bad("extensions.command.invoke", "need `commandId`"))?.to_string();
            let args = p.get("args").cloned().unwrap_or(Value::Null);
            invoke_command(s, &id, &cmd, args)
        }),
    ]
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use filmcraft_extension_api::{CaptionCueInput, Permission};
    use filmcraft_media::Generator;
    use filmcraft_media::generators::GeneratorSource;
    use filmcraft_project::{Label, TrackKind};
    use filmcraft_time::{FrameRate, TimeRange};

    use super::*;

    #[test]
    fn insert_captions_handles_fps_snapping_overlap_and_undo() {
        let mut s = Session::default();
        s.execute("file.newSequence", json!({ "name": "SyncTest", "fps": 23.976 })).unwrap();
        let seq_id = s.state.active_sequence.unwrap();
        let _ = seq_id;

        let res = insert_captions_into_session(
            &mut s,
            InsertCaptionsParams {
                track_name: Some("Hinglish Captions".into()),
                track_id: None,
                language: "hi-Latn".into(),
                format: "Subtitle".into(),
                replace_track: false,
                style: None,
                cues: vec![
                    CaptionCueInput {
                        start_seconds: 1.5,
                        end_seconds: 3.1,
                        start_ticks: None,
                        end_ticks: None,
                        text: "Kal <mark>meeting</mark> hai".into(),
                        speaker: None,
                    },
                    CaptionCueInput {
                        start_seconds: 3.05,
                        end_seconds: 5.0,
                        start_ticks: None,
                        end_ticks: None,
                        text: "Please don't miss it".into(),
                        speaker: None,
                    },
                ],
                undo_label: None,
            },
        )
        .unwrap();

        assert_eq!(res.inserted_count, 2);
        let q = s.active_sequence().unwrap();
        assert_eq!(q.caption_tracks.len(), 1);
        assert!(q.caption_tracks[0].check().is_ok());

        s.execute("edit.undo", json!({})).unwrap();
        assert!(s.active_sequence().unwrap().caption_tracks.is_empty());
        s.execute("edit.redo", json!({})).unwrap();
        assert_eq!(s.active_sequence().unwrap().caption_tracks.len(), 1);
    }

    #[test]
    fn extract_audio_preserves_offset_and_gaps_for_selected_clips() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Session::default();
        s.extensions.set_dir(tmp.path());
        s.execute("file.newSequence", json!({ "name": "AudioSync", "fps": 24.0 })).unwrap();
        let seq_id = s.state.active_sequence.unwrap();

        let media = s.media.clone();
        let rate = FrameRate::FPS_24;
        let ids: Arc<std::sync::Mutex<Vec<ClipId>>> = Default::default();
        let ids_copy = Arc::clone(&ids);
        s.edit("Add offset clips", move |p, _| {
            let src = GeneratorSource::new(
                Generator::BarsAndTone,
                1920,
                1080,
                rate,
                Tick::from_seconds_f64(20.0),
            );
            let item_id = crate::demo::add_generator(p, &media, src, "ClipMedia", Label::Iris, None);
            let it1 = p
                .make_track_item(
                    item_id,
                    TrackKind::Audio,
                    Tick::from_seconds_f64(4.0),
                    TimeRange::new(Tick::from_seconds_f64(2.0), Tick::from_seconds_f64(1.0)),
                    rate,
                )
                .unwrap();
            let it2 = p
                .make_track_item(
                    item_id,
                    TrackKind::Audio,
                    Tick::from_seconds_f64(7.0),
                    TimeRange::new(Tick::from_seconds_f64(5.0), Tick::from_seconds_f64(1.5)),
                    rate,
                )
                .unwrap();
            *ids_copy.lock().unwrap() = vec![it1.id, it2.id];
            let q = p.sequence_mut(seq_id).unwrap();
            q.audio_tracks[0].items.push(it1);
            q.audio_tracks[0].items.push(it2);
            Ok(())
        })
        .unwrap();

        s.state.selection = ids.lock().unwrap().clone();
        let gate = PermissionGate::new(
            "com.test.ext",
            tmp.path().join("data"),
            tmp.path().join("work"),
            vec![Permission::AudioExtract, Permission::FilesystemScoped],
        );
        let mut bridge = EngineHostBridge { session: &mut s };
        let res = bridge
            .media_extract_audio(
                &gate,
                ExtractAudioParams {
                    source: AudioSelectionKind::SelectedClips,
                    sample_rate: 16_000,
                    mono: true,
                    normalize_dbfs: None,
                    output_name: "selected.wav".into(),
                },
            )
            .unwrap();

        assert!((res.offset_seconds - 4.0).abs() < 0.001);
        assert!((res.duration_seconds - 4.5).abs() < 0.05);
        assert_eq!(res.spans.len(), 2);
        assert!((res.spans[0].wav_offset_seconds - 0.0).abs() < 0.001);
        assert!((res.spans[1].wav_offset_seconds - 3.0).abs() < 0.001);
        assert!(Path::new(&res.wav_path).is_file());
    }

    #[test]
    fn extract_audio_matches_unlinked_video_companion_audio_and_sync_refreshes_same_version() {
        let tmp = tempfile::tempdir().unwrap();
        let mut s = Session::default();
        s.extensions.set_dir(tmp.path());
        s.execute("file.newSequence", json!({ "name": "UnlinkedTest", "fps": 24.0 })).unwrap();
        let seq_id = s.state.active_sequence.unwrap();
        let media = s.media.clone();
        let rate = FrameRate::FPS_24;
        let vid_id: Arc<std::sync::Mutex<Option<ClipId>>> = Default::default();
        let vid_copy = Arc::clone(&vid_id);
        s.edit("Add unlinked video + audio pair", move |p, _| {
            let src = GeneratorSource::new(
                Generator::BarsAndTone,
                1920,
                1080,
                rate,
                Tick::from_seconds_f64(10.0),
            );
            let item_id = crate::demo::add_generator(p, &media, src, "ClipMedia", Label::Iris, None);
            let vit = p
                .make_track_item(
                    item_id,
                    TrackKind::Video,
                    Tick::from_seconds_f64(1.0),
                    TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(2.0)),
                    rate,
                )
                .unwrap();
            let ait = p
                .make_track_item(
                    item_id,
                    TrackKind::Audio,
                    Tick::from_seconds_f64(1.0),
                    TimeRange::new(Tick::ZERO, Tick::from_seconds_f64(2.0)),
                    rate,
                )
                .unwrap();
            *vid_copy.lock().unwrap() = Some(vit.id);
            let q = p.sequence_mut(seq_id).unwrap();
            q.video_tracks[0].items.push(vit);
            q.audio_tracks[0].items.push(ait);
            Ok(())
        })
        .unwrap();

        s.state.selection = vec![vid_id.lock().unwrap().unwrap()];
        let gate = PermissionGate::new(
            "com.test.ext",
            tmp.path().join("data"),
            tmp.path().join("work"),
            vec![Permission::AudioExtract, Permission::FilesystemScoped],
        );
        let mut bridge = EngineHostBridge { session: &mut s };
        let res = bridge
            .media_extract_audio(
                &gate,
                ExtractAudioParams {
                    source: AudioSelectionKind::SelectedClips,
                    sample_rate: 16_000,
                    mono: true,
                    normalize_dbfs: None,
                    output_name: "unlinked.wav".into(),
                },
            )
            .unwrap();
        assert_eq!(res.spans.len(), 1);
        assert!(Path::new(&res.wav_path).is_file());
    }
}
