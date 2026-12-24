use super::{parse_candidates, public_key_list};
use serde_json::json;
const A: &str = "03b209fd4f53a7170ea4444e0cb0a6bb6a53c2bd016926989cf85f9b0fba17a70c";
const B: &str = "02b209fd4f53a7170ea4444e0cb0a6bb6a53c2bd016926989cf85f9b0fba17a70c";
const C: &str = "036b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296";

/// `getcommittee` returns bare hex strings; `getnextblockvalidators` returns
/// objects carrying a `publickey`. Both are real, and both must parse.
#[test]
fn both_public_key_shapes_are_accepted() {
    let bare = json!([A, B]);
    assert_eq!(public_key_list(&bare, "getcommittee").unwrap(), vec![A, B]);

    let wrapped = json!([
        { "publickey": A, "votes": "100" },
        { "publickey": B, "votes": "50" },
    ]);
    assert_eq!(
        public_key_list(&wrapped, "getnextblockvalidators").unwrap(),
        vec![A, B]
    );
}

#[test]
fn a_malformed_entry_is_reported_not_skipped() {
    let entries = json!([A, { "novotes": true }]);
    assert!(public_key_list(&entries, "getcommittee").is_err());
}

/// NEO vote totals exceed what a JSON number carries safely, so the node sends
/// them as decimal strings. Parsing only numbers would read every candidate as
/// having zero votes.
#[test]
fn vote_totals_arrive_as_strings_and_are_parsed() {
    let result = json!([
        { "publickey": A, "votes": "1000000" },
        { "publickey": B, "votes": "2500000" },
    ]);
    let candidates = parse_candidates(&result).unwrap();
    assert_eq!(candidates[0].public_key, B);
    assert_eq!(candidates[0].votes, 2_500_000);
    assert_eq!(candidates[1].votes, 1_000_000);
}

/// Highest first, so the top of the list is the top of the vote.
#[test]
fn candidates_are_ordered_by_votes() {
    let result = json!([
        { "publickey": A, "votes": "10" },
        { "publickey": B, "votes": "900" },
        { "publickey": C, "votes": "40" },
    ]);
    let votes: Vec<i64> = parse_candidates(&result)
        .unwrap()
        .iter()
        .map(|candidate| candidate.votes)
        .collect();
    assert_eq!(votes, [900, 40, 10]);
}

/// A registered candidate with no votes yet is normal; it must not be dropped
/// or turned into an error.
#[test]
fn a_candidate_without_votes_is_kept_at_zero() {
    let result = json!([{ "publickey": A }]);
    let candidates = parse_candidates(&result).unwrap();
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].votes, 0);
}

#[test]
fn a_candidate_without_a_key_is_rejected() {
    let result = json!([{ "votes": "10" }]);
    assert!(parse_candidates(&result).is_err());
}

#[test]
fn an_empty_candidate_list_is_valid() {
    assert!(parse_candidates(&json!([])).unwrap().is_empty());
}

#[test]
fn invalid_governance_data_is_not_a_zero_vote_or_an_extra_member() {
    for votes in [
        json!(null),
        json!(-3),
        json!("3.5"),
        json!("n/a"),
        json!("9223372036854775808"),
    ] {
        assert!(parse_candidates(&json!([{"publickey":A,"votes":votes}])).is_err());
    }
    assert!(parse_candidates(&json!([{"publickey":A},{"publickey":A.to_uppercase()}])).is_err());
    assert!(public_key_list(&json!([A, A.to_uppercase()]), "getcommittee").is_err());
    assert!(public_key_list(&json!(["03aa"]), "getcommittee").is_err());
    assert!(parse_candidates(&json!([{"publickey":"03aa"}])).is_err());
}

#[test]
fn conflicting_memberships_require_a_new_head_before_resampling() {
    use std::cell::Cell;
    for changed in [false, true] {
        let hashes = Cell::new(0);
        let votes = Cell::new(0);
        let report = super::read_governance(None, |method, _| {
            Ok(match method {
                "getblockcount" => json!(5),
                "getblockhash" => {
                    let n = hashes.get();
                    hashes.set(n + 1);
                    json!(format!("{:064x}", if changed { n.min(1) } else { 0 }))
                }
                "getcommittee" => json!([A.to_uppercase(), B]),
                "getnextblockvalidators" => json!([A, if hashes.get() == 1 { C } else { B }]),
                "getcandidates" => {
                    votes.set(votes.get() + 1);
                    json!([{"publickey":C}])
                }
                _ => unreachable!(),
            })
        });
        if changed {
            let (_, _, snapshot) = report.unwrap();
            assert_eq!(snapshot.next_validators, [A, B]);
            assert_eq!(snapshot.candidates[0].votes, 0);
            assert_eq!((hashes.get(), votes.get()), (4, 1));
        } else {
            assert!(report.is_err());
            assert_eq!((hashes.get(), votes.get()), (2, 0));
        }
    }
}

#[test]
fn governance_retries_only_once_and_never_mixes_two_heads() {
    for stable in [true, false] {
        let count = std::cell::Cell::new(0);
        let report = super::read_governance(None, |method, _| {
            let index = count.get();
            Ok(match method {
                "getblockcount" => json!(5),
                "getblockhash" => {
                    count.set(index + 1);
                    json!(format!(
                        "{:064x}",
                        if stable { index.min(1) } else { index }
                    ))
                }
                "getcommittee" | "getnextblockvalidators" => {
                    json!([if index == 1 { A } else { B }])
                }
                "getcandidates" => json!([{"publickey":C,"votes":index}]),
                _ => unreachable!(),
            })
        });
        assert_eq!(count.get(), 4);
        if stable {
            let (height, _, r) = report.unwrap();
            assert_eq!(height, 4);
            assert_eq!(r.committee, [B]);
            assert!(r.is_validator(&B.to_uppercase()));
            assert_eq!(r.candidate_standing(&C.to_uppercase()).unwrap().votes, 3);
        } else {
            assert!(report.is_err());
        }
    }
}
