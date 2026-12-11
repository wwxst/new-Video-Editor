mod common;

use arc_core::engine::{ApplyRequest, Control, Source};
use arc_core::error::ErrorKind;
use arc_core::{Command, Time};
use common::*;
use serde_json::json;

fn kind_of(r: Result<impl std::fmt::Debug, arc_core::CommandError>) -> ErrorKind {
    r.expect_err("expected error").kind
}

#[test]
fn add_clip_and_describe_state() {
    let mut e = engine_with_media();
    let r = e
        .apply(req(cmds(json!([
            {"op": "timeline.add_clip", "id": "cl_1", "track": "tr_v1", "asset": "as_a",
             "start": "00:00:00:00", "duration": "00:00:05:00", "source_in": "00:00:10:00"}
        ]))))
        .expect("add");
    assert_eq!(r.result.revision, 2);
    assert_eq!(r.result.diff.clips_added.len(), 1);
    let p = e.snapshot();
    let c = p
        .sequence()
        .expect("seq")
        .clip(&"cl_1".parse_clip())
        .expect("clip")
        .clone();
    assert_eq!(c.start, Time::ZERO);
    assert_eq!(c.duration, Time::secs(5));
    assert_eq!(c.source_in, Time::secs(10));
    // the journaled form is resolved: timecodes became exact rationals
    let j = serde_json::to_value(&r.entry.commands[0]).expect("ser");
    assert_eq!(j["start"], json!({"num": 0, "den": 1}));
}

trait ParseClip {
    fn parse_clip(&self) -> arc_core::ids::ClipId;
}
impl ParseClip for &str {
    fn parse_clip(&self) -> arc_core::ids::ClipId {
        arc_core::ids::ClipId::parse(self).expect("clip id")
    }
}

#[test]
fn rejects_overlap_and_off_boundary_and_unknowns() {
    let mut e = engine_with_media();
    e.apply(req(cmds(json!([{"op":"timeline.add_clip","id":"cl_1","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":5,"den":1}}])))).expect("ok");
    let overlap = cmds(
        json!([{"op":"timeline.add_clip","track":"tr_v1","asset":"as_a","start":{"num":4,"den":1},"duration":{"num":2,"den":1}}]),
    );
    assert_eq!(kind_of(e.apply(req(overlap))), ErrorKind::Overlap);
    let off = cmds(
        json!([{"op":"timeline.add_clip","track":"tr_v2","asset":"as_a","start":{"num":1,"den":60},"duration":{"num":1,"den":1}}]),
    );
    assert_eq!(kind_of(e.apply(req(off))), ErrorKind::OffFrameBoundary);
    let unknown =
        cmds(json!([{"op":"timeline.move_clip","clip":"cl_nope","start":{"num":0,"den":1}}]));
    assert_eq!(kind_of(e.apply(req(unknown))), ErrorKind::UnknownClip);
    let past_media = cmds(
        json!([{"op":"timeline.add_clip","track":"tr_v2","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":61,"den":1}}]),
    );
    assert_eq!(
        kind_of(e.apply(req(past_media))),
        ErrorKind::SourceRangeExceeded
    );
    let df_wrong_rate = cmds(json!([{"op":"marker.add","at":"00:00:01;00","label":"x"}]));
    assert_eq!(
        kind_of(e.apply(req(df_wrong_rate))),
        ErrorKind::DropFrameNotAllowed
    );
    let wrong_kind = cmds(
        json!([{"op":"title.add","track":"tr_a1","text":"hi","start":{"num":0,"den":1},"duration":{"num":1,"den":1}}]),
    );
    assert_eq!(
        kind_of(e.apply(req(wrong_kind))),
        ErrorKind::TrackKindMismatch
    );
    // failed batches leave state untouched
    assert_eq!(e.revision(), 2);
}

#[test]
fn batches_are_atomic_and_errors_carry_paths() {
    let mut e = engine_with_media();
    let before = e.snapshot().canonical_hash();
    let err = e
        .apply(req(cmds(json!([
            {"op":"timeline.add_clip","id":"cl_ok","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":1,"den":1}},
            {"op":"timeline.add_clip","track":"tr_missing","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":1,"den":1}}
        ]))))
        .expect_err("second command fails");
    assert_eq!(err.kind, ErrorKind::UnknownTrack);
    assert_eq!(err.path.as_deref(), Some("track"));
    assert_eq!(e.snapshot().canonical_hash(), before);
    assert_eq!(e.revision(), 1);
}

#[test]
fn stale_revision_dry_run_idempotency() {
    let mut e = engine_with_media();
    let c = cmds(json!([{"op":"marker.add","at":{"num":1,"den":1},"label":"m"}]));
    let stale = ApplyRequest {
        base_revision: Some(0),
        commands: c.clone(),
        ..Default::default()
    };
    let err = e.apply(stale).expect_err("stale");
    assert_eq!(err.kind, ErrorKind::StaleRevision);
    assert_eq!(
        err.details
            .as_ref()
            .and_then(|d| d["current_revision"].as_u64()),
        Some(1)
    );

    let dry = ApplyRequest {
        commands: c.clone(),
        dry_run: true,
        ..Default::default()
    };
    let r = e.apply(dry).expect("dry");
    assert!(r.result.dry_run);
    assert_eq!(e.revision(), 1);

    let k = ApplyRequest {
        commands: c.clone(),
        idempotency_key: Some("k1".into()),
        ..Default::default()
    };
    let first = e.apply(k.clone()).expect("first");
    let again = e.apply(k).expect("again");
    assert_eq!(first.result, again.result);
    assert!(
        again.entry.commands.is_empty(),
        "idempotent replay must not be journaled"
    );
    assert_eq!(e.revision(), 2);
}

#[test]
fn clients_cannot_send_internal_restore() {
    let mut e = engine_with_media();
    let inv = arc_core::command::inverse_of(&e.snapshot(), &e.snapshot());
    let r = ApplyRequest {
        commands: vec![inv],
        source: Some(Source::Client("agent".into())),
        ..Default::default()
    };
    assert_eq!(kind_of(e.apply(r)), ErrorKind::ForbiddenOp);
}

#[test]
fn trim_split_ripple_and_transitions() {
    let mut e = engine_with_media();
    e.apply(req(cmds(json!([
        {"op":"timeline.add_clip","id":"cl_a","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":4,"den":1},"source_in":{"num":2,"den":1}},
        {"op":"timeline.add_clip","id":"cl_b","track":"tr_v1","asset":"as_a","start":{"num":4,"den":1},"duration":{"num":4,"den":1},"source_in":{"num":20,"den":1}},
        {"op":"timeline.add_clip","id":"cl_c","track":"tr_v1","asset":"as_a","start":{"num":10,"den":1},"duration":{"num":2,"den":1},"source_in":{"num":30,"den":1}}
    ])))).expect("clips");
    // transition needs adjacency and handles
    e.apply(req(cmds(json!([{"op":"timeline.add_transition","id":"tx_1","a":"cl_a","b":"cl_b","duration":"00:00:01:00"}])))).expect("tx");
    let bad = cmds(
        json!([{"op":"timeline.add_transition","a":"cl_b","b":"cl_c","duration":{"num":1,"den":1}}]),
    );
    assert_eq!(kind_of(e.apply(req(bad))), ErrorKind::TransitionBroken);
    // moving cl_b breaks adjacency → rejected
    let mv = cmds(json!([{"op":"timeline.move_clip","clip":"cl_b","start":{"num":5,"den":1}}]));
    assert_eq!(kind_of(e.apply(req(mv))), ErrorKind::TransitionBroken);
    // split cl_a: transition follows the right part
    e.apply(req(cmds(
        json!([{"op":"timeline.split_clip","clip":"cl_a","at":{"num":2,"den":1},"new_id":"cl_a2"}]),
    )))
    .expect("split");
    let p = e.snapshot();
    let s = p.sequence().expect("seq");
    let a2 = s.clip(&"cl_a2".parse_clip()).expect("a2");
    assert_eq!(a2.source_in, Time::secs(4));
    assert_eq!(s.tracks[0].transitions[0].a, "cl_a2".parse_clip());
    // ripple remove shifts later clips left on the same track
    e.apply(req(cmds(
        json!([{"op":"timeline.remove_clip","clip":"cl_c","ripple":"none"}]),
    )))
    .expect("rm c");
    e.apply(req(cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_b","edge":"out","to":{"num":7,"den":1}}]),
    )))
    .expect("trim");
    e.apply(req(cmds(
        json!([{"op":"timeline.remove_clip","clip":"cl_a","ripple":"track"}]),
    )))
    .expect("ripple");
    let p = e.snapshot();
    let s = p.sequence().expect("seq");
    assert_eq!(s.clip(&"cl_a2".parse_clip()).expect("a2").start, Time::ZERO);
    assert_eq!(
        s.clip(&"cl_b".parse_clip()).expect("b").start,
        Time::secs(2)
    );
    // in-edge trim adjusts source_in
    e.apply(req(cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_b","edge":"in","to":{"num":3,"den":1}}]),
    )))
    .expect_err("breaks transition");
}

/// A missing `asset.probe` means the media duration is unknown; the engine must not treat that as
/// infinitely extendable. Stills and titles are exempt because they have no source duration.
#[test]
fn outward_trim_requires_a_known_media_duration() {
    let mut e = engine_with_media();
    e.apply(req(vec![
        Command::AssetImport {
            id: Some(arc_core::ids::AssetId::parse("as_unknown").expect("asset id")),
            path: "unknown.mov".into(),
            kind: arc_core::model::AssetKind::Video,
            probe: None,
            status: Default::default(),
        },
        Command::AssetImport {
            id: Some(arc_core::ids::AssetId::parse("as_still").expect("asset id")),
            path: "still.png".into(),
            kind: arc_core::model::AssetKind::Image,
            probe: None,
            status: Default::default(),
        },
    ]))
    .expect("unknown-probe assets");
    e.apply(req(cmds(json!([
        {"op":"timeline.add_clip","id":"cl_u","track":"tr_v1","asset":"as_unknown","start":{"num":0,"den":1},"duration":{"num":4,"den":1}},
        {"op":"timeline.add_clip","id":"cl_i","track":"tr_v2","asset":"as_still","start":{"num":0,"den":1},"duration":{"num":2,"den":1}},
        {"op":"title.add","id":"cl_t","track":"tr_v2","text":"t","start":{"num":10,"den":1},"duration":{"num":2,"den":1}}
    ]))))
    .expect("clips");

    let before = e.snapshot().canonical_hash();
    let extend = cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_u","edge":"out","to":{"num":5,"den":1}}]),
    );
    assert_eq!(
        kind_of(e.apply(req(extend))),
        ErrorKind::SourceRangeExceeded,
        "an unprobed video must not extend past its clip range"
    );
    assert_eq!(
        e.snapshot().canonical_hash(),
        before,
        "a rejected trim must leave the project untouched"
    );

    // Inward trims do not invent media.
    e.apply(req(cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_u","edge":"out","to":{"num":3,"den":1}}]),
    )))
    .expect("inward out trim");
    // The in-edge shifts source_in within [0, source_out]; it never needs a known duration.
    e.apply(req(cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_u","edge":"in","to":{"num":1,"den":1}}]),
    )))
    .expect("inward in trim");

    // Still images and titles have no source media and may be extended freely.
    e.apply(req(cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_i","edge":"out","to":{"num":4,"den":1}}]),
    )))
    .expect("still image extension");
    e.apply(req(cmds(
        json!([{"op":"timeline.trim_clip","clip":"cl_t","edge":"out","to":{"num":13,"den":1}}]),
    )))
    .expect("title extension");
}

/// Async media probing is cached metadata: installing a probe must not create a revision, journal
/// entry or undo step, and a probe that would make an existing clip illegal must be rejected.
#[test]
fn install_asset_probes_is_metadata_only_and_validated() {
    let mut e = engine_with_media();
    let asset = arc_core::ids::AssetId::parse("as_u").expect("asset id");
    e.apply(req(vec![Command::AssetImport {
        id: Some(asset.clone()),
        path: "unknown.mov".into(),
        kind: arc_core::model::AssetKind::Video,
        probe: None,
        status: Default::default(),
    }]))
    .expect("unprobed asset");
    e.apply(req(cmds(json!([
        {"op":"timeline.add_clip","id":"cl_u","track":"tr_v1","asset":"as_u","start":{"num":0,"den":1},"duration":{"num":4,"den":1}}
    ]))))
    .expect("clip");

    let revision = e.revision();
    let confirmed = e.confirmed_revision();
    let before = e.snapshot().canonical_hash();
    let error = e
        .install_asset_probes([(asset.clone(), video_probe(2))])
        .expect_err("a two-second probe cannot cover a four-second clip");
    assert_eq!(error.kind, ErrorKind::SourceRangeExceeded);
    assert_eq!(
        e.snapshot().canonical_hash(),
        before,
        "a rejected probe must leave the project unchanged"
    );
    assert_eq!(e.revision(), revision);

    assert!(
        e.install_asset_probes([(asset.clone(), video_probe(10))])
            .expect("install"),
        "a fitting probe is installed"
    );
    assert_eq!(e.revision(), revision, "metadata refresh is not a revision");
    assert_eq!(e.confirmed_revision(), confirmed);
    let probe = e
        .snapshot()
        .assets
        .get(&asset)
        .and_then(|asset| asset.probe.clone())
        .expect("probe");
    assert_eq!(probe.duration, Time::secs(10));

    assert!(
        !e.install_asset_probes([(asset, video_probe(20))])
            .expect("duplicate"),
        "a late duplicate must not overwrite the cached probe"
    );
}

/// Phase 4D: splitting must preserve source/speed/audio metadata, rebase keyframes onto the new
/// clip start, keep fade ownership on the correct side and move an outgoing transition.
#[test]
fn split_preserves_media_audio_keyframes_and_transitions() {
    let mut e = engine_with_media();
    e.apply(req(cmds(json!([
        {"op":"timeline.add_clip","id":"cl_prev","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":5,"den":1},"source_in":{"num":10,"den":1}},
        {"op":"timeline.add_clip","id":"cl_mid","track":"tr_v1","asset":"as_a","start":{"num":5,"den":1},"duration":{"num":10,"den":1},"source_in":{"num":2,"den":1},"speed":{"num":2,"den":1}},
        {"op":"timeline.add_clip","id":"cl_next","track":"tr_v1","asset":"as_a","start":{"num":15,"den":1},"duration":{"num":5,"den":1},"source_in":{"num":30,"den":1}}
    ]))))
    .expect("clips");
    e.apply(req(cmds(json!([
        {"op":"timeline.add_transition","id":"tx_in","a":"cl_prev","b":"cl_mid","duration":{"num":1,"den":1}},
        {"op":"timeline.add_transition","id":"tx_out","a":"cl_mid","b":"cl_next","duration":{"num":1,"den":1}}
    ]))))
    .expect("transitions");
    e.apply(req(cmds(json!([
        {"op":"audio.set_gain","clip":"cl_mid","gain_db":-6.0},
        {"op":"audio.set_pan","clip":"cl_mid","pan":0.25},
        {"op":"audio.set_fades","clip":"cl_mid","fade_in":{"num":2,"den":1},"fade_out":{"num":2,"den":1}},
        {"op":"effect.add","id":"fx_mid","clip":"cl_mid","effect":"core.color.correct"},
        {"op":"effect.set_params","clip":"cl_mid","effect":"fx_mid","params":{"exposure":{"curve":[
            {"t":{"num":0,"den":1},"v":0.0,"interp":"linear"},
            {"t":{"num":4,"den":1},"v":1.0,"interp":"linear"},
            {"t":{"num":8,"den":1},"v":0.0,"interp":"linear"}]}}}
    ]))))
    .expect("audio and effect");

    let split = e
        .apply(req(cmds(json!([
            {"op":"timeline.split_clip","clip":"cl_mid","at":{"num":8,"den":1}}
        ]))))
        .expect("split");
    let new_id = split.result.resulting[0]["new_id"]
        .as_str()
        .expect("new id")
        .to_string();
    let new_id = arc_core::ids::ClipId::parse(&new_id).expect("clip id");
    let split_id = "cl_mid".parse_clip();

    let p = e.snapshot();
    let track = &p.sequence().expect("seq").tracks[0];
    let find = |id: &arc_core::ids::ClipId| track.clips.iter().find(|clip| &clip.id == id);
    let left = find(&split_id).expect("left");
    let right = find(&new_id).expect("right");
    assert_eq!(left.start, Time::secs(5));
    assert_eq!(left.duration, Time::secs(3));
    assert_eq!(left.source_in, Time::secs(2));
    assert_eq!(right.start, Time::secs(8));
    assert_eq!(right.duration, Time::secs(7));
    assert_eq!(
        right.source_in,
        Time::secs(8),
        "source_in advances by left_dur × speed"
    );
    assert_eq!(right.speed, arc_core::Ratio::new(2, 1).expect("2x"));

    for side in [left, right] {
        assert_eq!(side.audio.gain_db, -6.0);
        assert_eq!(side.audio.pan, 0.25);
    }
    assert_eq!(left.audio.fade_in, Time::secs(2));
    assert_eq!(
        left.audio.fade_out,
        Time::ZERO,
        "fade-out belongs to the right part"
    );
    assert_eq!(
        right.audio.fade_in,
        Time::ZERO,
        "fade-in belongs to the left part"
    );
    assert_eq!(right.audio.fade_out, Time::secs(2));

    let fx_id = arc_core::ids::EffectId::parse("fx_mid").expect("effect id");
    assert_eq!(left.effects.len(), 1);
    assert_eq!(right.effects.len(), 1);
    assert_eq!(left.effects[0].id, fx_id);
    assert_ne!(
        right.effects[0].id, fx_id,
        "the right part gets a new EffectId"
    );
    let left_param = &left.effects[0].params["exposure"];
    let right_param = &right.effects[0].params["exposure"];
    let arc_core::model::Param::Curve { curve: left_curve } = left_param else {
        panic!("left curve");
    };
    let arc_core::model::Param::Curve { curve: right_curve } = right_param else {
        panic!("right curve");
    };
    assert_eq!(
        left_curve.iter().map(|k| k.t).collect::<Vec<_>>(),
        vec![Time::ZERO, Time::secs(4), Time::secs(8)]
    );
    assert_eq!(
        right_curve.iter().map(|k| k.t).collect::<Vec<_>>(),
        vec![Time::new(-3, 1).expect("-3"), Time::secs(1), Time::secs(5)],
        "right keyframes are rebased onto the new clip start"
    );
    assert!(
        (left_param.eval(left.duration) - right_param.eval(Time::ZERO)).abs() < 1e-9,
        "the curve value must be continuous across the cut"
    );

    let tx_in = track
        .transitions
        .iter()
        .find(|x| x.b == split_id)
        .expect("incoming transition stays on the left");
    assert_eq!(tx_in.a, "cl_prev".parse_clip());
    let tx_out = track
        .transitions
        .iter()
        .find(|x| x.a == new_id)
        .expect("outgoing transition moves to the right part");
    assert_eq!(tx_out.b, "cl_next".parse_clip());
    assert!(track.transitions.iter().all(|x| x.a != split_id));

    // One split batch is one undo step.
    e.undo(Source::Human).expect("undo split");
    let p = e.snapshot();
    let track = &p.sequence().expect("seq").tracks[0];
    let find = |id: &arc_core::ids::ClipId| track.clips.iter().find(|clip| &clip.id == id);
    let original = find(&split_id).expect("original clip");
    assert_eq!(original.duration, Time::secs(10));
    assert!(find(&new_id).is_none());
    e.redo(Source::Human).expect("redo split");
    assert_eq!(
        e.snapshot()
            .sequence()
            .expect("seq")
            .clip(&new_id)
            .expect("right")
            .duration,
        Time::secs(7)
    );
}

/// Splitting at an edge, inside a fade or on a locked track is refused; a batch containing an
/// invalid split and a deletion batch with an unknown clip leave the project untouched.
#[test]
fn split_and_delete_reject_invalid_batches_atomically() {
    let mut e = engine_with_media();
    e.apply(req(cmds(json!([
        {"op":"timeline.add_clip","id":"cl_a","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":4,"den":1}},
        {"op":"timeline.add_clip","id":"cl_b","track":"tr_v2","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":4,"den":1}}
    ]))))
    .expect("clips");
    for at in [0, 4] {
        let bad = cmds(json!([
            {"op":"timeline.split_clip","clip":"cl_a","at":{"num":at,"den":1}}
        ]));
        assert_eq!(kind_of(e.apply(req(bad))), ErrorKind::OutOfRange);
    }
    e.apply(req(cmds(json!([
        {"op":"audio.set_fades","clip":"cl_a","fade_in":{"num":2,"den":1},"fade_out":{"num":2,"den":1}}
    ]))))
    .expect("fades");

    let before = e.snapshot().canonical_hash();
    // Inside the fade-in: the left part would be shorter than its fade.
    let in_fade = cmds(json!([
        {"op":"timeline.split_clip","clip":"cl_a","at":{"num":1,"den":1}}
    ]));
    assert_eq!(kind_of(e.apply(req(in_fade))), ErrorKind::OutOfRange);
    assert_eq!(e.snapshot().canonical_hash(), before);

    // A valid candidate and an invalid one in one batch: nothing is applied.
    let batch = cmds(json!([
        {"op":"timeline.split_clip","clip":"cl_a","at":{"num":2,"den":1}},
        {"op":"timeline.split_clip","clip":"cl_b","at":{"num":0,"den":1}}
    ]));
    assert_eq!(kind_of(e.apply(req(batch))), ErrorKind::OutOfRange);
    assert_eq!(e.snapshot().canonical_hash(), before, "batch rollback");

    // A valid split still works after the rejected batch.
    let ok = cmds(json!([
        {"op":"timeline.split_clip","clip":"cl_a","at":{"num":2,"den":1}}
    ]));
    e.apply(req(ok)).expect("valid split");

    // Deletion: a missing ID fails the whole batch and keeps both clips.
    let before = e.snapshot().canonical_hash();
    let mut missing = cmds(json!([
        {"op":"timeline.remove_clip","clip":"cl_b","ripple":"none"}
    ]));
    let mut unknown = cmds(json!([
        {"op":"timeline.remove_clip","clip":"cl_nope","ripple":"none"}
    ]));
    missing.append(&mut unknown);
    assert_eq!(kind_of(e.apply(req(missing))), ErrorKind::UnknownClip);
    assert_eq!(e.snapshot().canonical_hash(), before);
    assert!(e.snapshot().sequence().expect("seq").tracks[1].clips.len() == 1);

    // Locked tracks refuse the split before touching anything.
    e.apply(req(cmds(json!([
        {"op":"track.set_properties","track":"tr_v2","locked":true}
    ]))))
    .expect("lock");
    let locked = cmds(json!([
        {"op":"timeline.split_clip","clip":"cl_b","at":{"num":2,"den":1}}
    ]));
    assert_eq!(kind_of(e.apply(req(locked))), ErrorKind::TrackLocked);
}

#[test]
fn effects_validate_against_manifest() {
    let mut e = engine_with_media();
    e.apply(req(cmds(json!([{"op":"timeline.add_clip","id":"cl_1","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":2,"den":1}}])))).expect("clip");
    let r = e
        .apply(req(cmds(
            json!([{"op":"effect.add","id":"fx_1","clip":"cl_1","effect":"core.color.correct"}]),
        )))
        .expect("fx");
    // defaults are filled into the resolved command
    let j = serde_json::to_value(&r.entry.commands[0]).expect("ser");
    assert_eq!(j["params"]["contrast"], json!({"static": 1.0}));
    let out_of_range = cmds(
        json!([{"op":"effect.set_params","clip":"cl_1","effect":"fx_1","params":{"exposure":{"static":9.0}}}]),
    );
    assert_eq!(kind_of(e.apply(req(out_of_range))), ErrorKind::OutOfRange);
    let unknown_param = cmds(
        json!([{"op":"effect.set_params","clip":"cl_1","effect":"fx_1","params":{"gamma":{"static":1.0}}}]),
    );
    assert_eq!(
        kind_of(e.apply(req(unknown_param))),
        ErrorKind::InvalidValue
    );
    let unknown_fx = cmds(json!([{"op":"effect.add","clip":"cl_1","effect":"core.nope"}]));
    assert_eq!(kind_of(e.apply(req(unknown_fx))), ErrorKind::UnknownEffect);
    let curve = cmds(
        json!([{"op":"effect.set_params","clip":"cl_1","effect":"fx_1","params":{"exposure":{"curve":[
        {"t":{"num":0,"den":1},"v":0.0,"interp":"linear"},{"t":{"num":1,"den":1},"v":1.0,"interp":"linear"}]}}}]),
    );
    e.apply(req(curve)).expect("curve");
}

#[test]
fn undo_redo_restore_exact_state() {
    let mut e = engine_with_media();
    let h0 = e.snapshot().canonical_hash();
    e.apply(req(cmds(json!([{"op":"timeline.add_clip","id":"cl_1","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":2,"den":1}}])))).expect("a");
    let h1 = e.snapshot().canonical_hash();
    e.apply(req(cmds(json!([{"op":"project.rename","name":"Renamed"}]))))
        .expect("b");
    e.undo(Source::Human).expect("undo 1");
    assert_eq!(e.snapshot().canonical_hash(), h1);
    e.undo(Source::Human).expect("undo 2");
    assert_eq!(e.snapshot().canonical_hash(), h0);
    e.redo(Source::Human).expect("redo");
    assert_eq!(e.snapshot().canonical_hash(), h1);
    assert_eq!(e.revision(), 6, "undo and redo each create a revision");
    // a new edit clears redo
    e.apply(req(cmds(
        json!([{"op":"marker.add","at":{"num":0,"den":1},"label":"m"}]),
    )))
    .expect("c");
    assert_eq!(kind_of(e.redo(Source::Human)), ErrorKind::NothingToRedo);
}

#[test]
fn control_and_takeover() {
    let mut e = engine_with_media();
    let agent = Source::Client("agent_1".into());
    let mk = |src: &Source| ApplyRequest {
        commands: cmds(json!([{"op":"marker.add","at":{"num":0,"den":1},"label":"x"}])),
        source: Some(src.clone()),
        ..Default::default()
    };
    e.apply(mk(&agent)).expect("shared allows agents");
    e.set_control(Control::Human);
    assert_eq!(kind_of(e.apply(mk(&agent))), ErrorKind::NotInControl);
    e.set_control(Control::Agent("agent_1".into()));
    e.apply(mk(&agent)).expect("holder may edit");
    assert_eq!(
        kind_of(e.apply(mk(&Source::Client("other".into())))),
        ErrorKind::NotInControl
    );
    // a human edit while an agent holds control takes over automatically
    e.apply(mk(&Source::Human)).expect("human always allowed");
    assert_eq!(e.control(), &Control::Human);
    assert_eq!(kind_of(e.apply(mk(&agent))), ErrorKind::NotInControl);
}

#[test]
fn rollback_unconfirmed_restores_last_acknowledged_state() {
    let mut e = engine_with_media();
    e.confirm(e.revision());
    let acked = e.snapshot().canonical_hash();
    let rev = e.revision();
    e.apply(req(cmds(json!([{"op":"project.rename","name":"A"}]))))
        .expect("1");
    e.apply(req(cmds(json!([{"op":"project.rename","name":"B"}]))))
        .expect("2");
    let rolled = e.rollback_unconfirmed();
    assert_eq!(rolled, vec![rev + 1, rev + 2]);
    assert_eq!(e.revision(), rev);
    assert_eq!(e.snapshot().canonical_hash(), acked);
}

#[test]
fn replay_reproduces_revisions() {
    let mut a = engine_with_media();
    let base = (*a.snapshot()).clone();
    let base_rev = a.revision();
    let mut entries = Vec::new();
    for c in [
        json!([{"op":"timeline.add_clip","id":"cl_1","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":2,"den":1}}]),
        json!([{"op":"timeline.split_clip","clip":"cl_1","at":{"num":1,"den":1}}]),
        json!([{"op":"effect.add","clip":"cl_1","effect":"core.color.correct"}]),
    ] {
        entries.push(a.apply(req(cmds(c))).expect("apply").entry);
    }
    entries.push(a.undo(Source::Human).expect("undo").entry);
    let mut b = arc_core::Engine::new(base, base_rev, catalog()).expect("b");
    for en in &entries {
        b.replay(en).expect("replay");
    }
    assert_eq!(a.snapshot().canonical_hash(), b.snapshot().canonical_hash());
    assert_eq!(a.revision(), b.revision());
    // history rebuilt: redo works after replay
    b.redo(Source::Human).expect("redo after replay");
}

/// F-12: replaying a redo must pop the redo stack, exactly like `Engine::redo` does live.
/// Replaying it used to push a fresh undo entry and leave the redo stack intact, so a second redo
/// after recovery re-applied an already-applied batch (audit F-12, experiment E).
#[test]
fn replayed_redo_does_not_leave_a_phantom_redo() {
    let mut a = engine_with_media();
    let base = (*a.snapshot()).clone();
    let base_rev = a.revision();
    let mut entries = Vec::new();
    entries.push(
        a.apply(req(cmds(json!([
            {"op":"timeline.add_clip","id":"cl_1","track":"tr_v1","asset":"as_a","start":{"num":0,"den":1},"duration":{"num":2,"den":1}}
        ]))))
        .expect("add")
        .entry,
    );
    entries.push(a.undo(Source::Human).expect("undo").entry);
    entries.push(a.redo(Source::Human).expect("redo").entry);
    assert!(!a.can_redo(), "live redo consumed the redo stack");
    assert!(a.can_undo());

    let mut b = arc_core::Engine::new(base, base_rev, catalog()).expect("b");
    for en in &entries {
        b.replay(en).expect("replay");
    }
    assert_eq!(a.snapshot().canonical_hash(), b.snapshot().canonical_hash());
    assert_eq!(a.revision(), b.revision());
    assert!(
        !b.can_redo(),
        "a replayed redo must not leave a phantom redo"
    );
    assert!(b.can_undo());
    let err = b.redo(Source::Human).expect_err("nothing left to redo");
    assert_eq!(err.kind, arc_core::ErrorKind::NothingToRedo);
    let _ = Command::ProjectRename {
        name: String::new(),
    };
}

/// F-13: a clip with speed != 1 splits and trims in at any frame.
///
/// `source_in` is derived as `timeline offset x speed`, which is not on a sequence frame boundary
/// for most positions, and `validate_clip` used to reject it (audit F-13, experiment B). Derived
/// source times are exact rationals, so the rule now allows them when the clip plays at speed != 1
/// and keeps the frame-grid requirement at speed 1.
#[test]
fn speed_not_one_clips_split_and_trim_at_any_frame() {
    let mut e = engine_with_media();
    e.apply(req(cmds(json!([{
        "op":"timeline.add_clip","id":"cl_s","track":"tr_v1","asset":"as_a",
        "start":{"num":0,"den":1},"duration":{"num":2,"den":1},"speed":{"num":1,"den":2}
    }]))))
    .expect("half-speed clip");
    // frame 31 of 30 fps: source_in = 31/60 s, half a frame between boundaries
    e.apply(req(cmds(json!([{
        "op":"timeline.split_clip","clip":"cl_s","at":{"num":31,"den":30},"new_id":"cl_s2"
    }]))))
    .expect("split at an odd frame");
    let snapshot = (*e.snapshot()).clone();
    let seq = snapshot.sequence().expect("seq");
    let right = seq.clip(&"cl_s2".parse_clip()).expect("right part");
    assert_eq!(right.source_in, Time::new(31, 60).expect("t"));
    // in-edge trim by one more frame at half speed
    e.apply(req(cmds(json!([{
        "op":"timeline.trim_clip","clip":"cl_s2","edge":"in","to":{"num":32,"den":30}
    }]))))
    .expect("in-edge trim at an odd frame");
    let snapshot = (*e.snapshot()).clone();
    let seq = snapshot.sequence().expect("seq");
    assert_eq!(
        seq.clip(&"cl_s2".parse_clip()).expect("right").source_in,
        Time::new(32, 60).expect("t")
    );
    // a speed-1 clip still requires a frame-aligned source_in
    let err = e
        .apply(req(cmds(json!([{
            "op":"timeline.add_clip","id":"cl_f","track":"tr_v2","asset":"as_a",
            "start":{"num":0,"den":1},"duration":{"num":1,"den":1},
            "source_in":{"num":1,"den":60}
        }]))))
        .expect_err("sub-frame source_in at speed 1");
    assert_eq!(err.kind, ErrorKind::OffFrameBoundary);
}
/// F-29: removing a locked track must be refused, like every clip command on it.
#[test]
fn removing_a_locked_track_is_refused() {
    let mut e = engine_with_media();
    e.apply(req(cmds(
        json!([{"op":"track.set_properties","track":"tr_v1","locked":true}]),
    )))
    .expect("lock");
    let err = e
        .apply(req(cmds(json!([{"op":"track.remove","track":"tr_v1"}]))))
        .expect_err("locked track removed");
    assert_eq!(err.kind, ErrorKind::TrackLocked);
    e.apply(req(cmds(
        json!([{"op":"track.set_properties","track":"tr_v1","locked":false}]),
    )))
    .expect("unlock");
    e.apply(req(cmds(json!([{"op":"track.remove","track":"tr_v1"}]))))
        .expect("unlocked track removal");
}
/// The project ratio is real document state: changing it is a command, it survives undo, and an
/// impossible canvas size is refused before anything changes.
#[test]
fn sequence_resolution_changes_and_undo_restores_it() {
    let mut e = engine_with_media();
    let before = e.snapshot().sequence().expect("seq").resolution;
    assert_eq!((before.w, before.h), (1920, 1080));

    e.apply(req(cmds(json!([{
        "op": "sequence.set_resolution",
        "resolution": {"w": 1080, "h": 1920}
    }]))))
    .expect("portrait canvas");
    let after = e.snapshot().sequence().expect("seq").resolution;
    assert_eq!((after.w, after.h), (1080, 1920));

    e.undo(Source::Human).expect("undo");
    let undone = e.snapshot().sequence().expect("seq").resolution;
    assert_eq!(undone, before, "undo must restore the previous canvas size");
    e.redo(Source::Human).expect("redo");
    assert_eq!(e.snapshot().sequence().expect("seq").resolution, after);
}

#[test]
fn impossible_sequence_resolutions_are_refused() {
    let mut e = engine_with_media();
    for (w, h) in [(0u32, 1080u32), (1920, 0), (8193, 1080), (1920, 8193)] {
        let err = e
            .apply(req(cmds(json!([{
                "op": "sequence.set_resolution",
                "resolution": {"w": w, "h": h}
            }]))))
            .expect_err("impossible canvas accepted");
        assert_eq!(err.kind, ErrorKind::OutOfRange, "{w}x{h}");
    }
    let seq = e.snapshot().sequence().expect("seq").resolution;
    assert_eq!(
        (seq.w, seq.h),
        (1920, 1080),
        "refusals leave the canvas untouched"
    );
}
