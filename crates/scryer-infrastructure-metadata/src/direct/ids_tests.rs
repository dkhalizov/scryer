use scryer_domain::ExternalId;

use super::{DirectId, stamp_identity};

#[test]
fn ids_encode_reference_values() {
    assert_eq!(DirectId::TmdbMovie(910001).encode(), 1099512537777);
    assert_eq!(DirectId::TmdbMovie(910002).encode(), 1099512537778);
    assert_eq!(DirectId::TvdbSeries(920001).encode(), 2199024175553);
    assert_eq!(DirectId::TmdbSeries(930002).encode(), 3298535813330);
}

#[test]
fn ids_round_trip_and_exceed_i32() {
    for id in [
        DirectId::TmdbMovie(910001),
        DirectId::TvdbSeries(920001),
        DirectId::TmdbSeries(930002),
    ] {
        assert_eq!(DirectId::decode(id.encode()), Some(id));
        assert!(id.encode() > i64::from(i32::MAX), "{id:?}");
    }
}

#[test]
fn ids_decode_rejects_foreign_and_junk() {
    for smg_id in [12345, i64::from(i32::MAX), 1 << 40, (4 << 40) | 5, -1] {
        assert_eq!(DirectId::decode(smg_id), None, "{smg_id}");
    }
}

#[test]
fn stamp_identity_replaces_smg_entry() {
    let mut smg_id = Some(777);
    let mut external_ids = vec![
        ExternalId::with_kind("smg", "title", "777"),
        ExternalId::with_kind("tmdb", "movie", "910001"),
    ];

    stamp_identity(DirectId::TmdbMovie(910001), &mut smg_id, &mut external_ids);

    assert_eq!(smg_id, Some(1099512537777));
    let mut keys = external_ids.iter().map(ExternalId::key).collect::<Vec<_>>();
    keys.sort();
    assert_eq!(keys, ["smg:title:1099512537777", "tmdb:movie:910001"]);
}
