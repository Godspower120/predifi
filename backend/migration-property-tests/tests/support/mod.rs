//! Proptest strategies for representative migration datasets.
//!
//! Amounts are generated as decimal strings. Legacy baselines that store
//! amounts as `BIGINT` get integers only; numeric baselines get values with the
//! full seven-decimal scale so precision handling is exercised.

use proptest::prelude::*;

use predifi_migration_property_tests::{Dataset, PoolRow, PredictionRow, ReferralRow};

const BIGINT_MAX: i64 = i64::MAX;
const NUMERIC_MAX: &str = "9999999999999999999999999.9999999";

fn address() -> impl Strategy<Value = String> {
    "[A-Z2-7]{55}".prop_map(|body| format!("G{body}"))
}

fn epoch() -> impl Strategy<Value = i64> {
    1_600_000_000i64..1_800_000_000i64
}

fn state_and_result() -> impl Strategy<Value = (String, Option<String>)> {
    prop::sample::select(vec!["active", "closed", "settled"]).prop_map(|state| {
        let result = (state == "settled").then(|| "home".to_string());
        (state.to_string(), result)
    })
}

fn amount(numeric: bool) -> BoxedStrategy<String> {
    if numeric {
        prop_oneof![
            Just("0".to_string()),
            Just(NUMERIC_MAX.to_string()),
            (0i64..=1_000_000_000_000i64, 0i64..=9_999_999i64)
                .prop_map(|(whole, fraction)| format!("{whole}.{fraction:07}")),
        ]
        .boxed()
    } else {
        prop_oneof![
            Just("0".to_string()),
            Just(BIGINT_MAX.to_string()),
            (0i64..=9_000_000_000_000_000i64).prop_map(|value| value.to_string()),
        ]
        .boxed()
    }
}

fn pool_fields(numeric: bool) -> impl Strategy<Value = PoolRow> {
    (
        "[ -~]{1,40}",
        prop::sample::select(vec!["", "Sports", "Crypto", "Politics", "Tech"]),
        amount(numeric),
        epoch(),
        state_and_result(),
        address(),
        address(),
        epoch(),
    )
        .prop_map(
            |(
                name,
                category,
                total_stake,
                end_time,
                (state, result),
                creator,
                token,
                created_at,
            )| {
                PoolRow {
                    pool_id: 0,
                    name,
                    category: category.to_string(),
                    total_stake,
                    end_time,
                    state,
                    creator,
                    token,
                    result,
                    created_at,
                }
            },
        )
}

fn prediction_fields(numeric: bool, pool_ids: Vec<i64>) -> impl Strategy<Value = PredictionRow> {
    (
        prop::sample::select(pool_ids),
        address(),
        0i32..=7,
        amount(numeric),
        epoch(),
    )
        .prop_map(
            |(pool_id, user_address, outcome, amount, created_at)| PredictionRow {
                id: 0,
                pool_id,
                user_address,
                outcome,
                amount,
                created_at,
            },
        )
}

fn referral_fields(numeric: bool, pool_ids: Vec<i64>) -> impl Strategy<Value = ReferralRow> {
    (
        address(),
        address(),
        prop::sample::select(pool_ids),
        amount(numeric),
        epoch(),
    )
        .prop_map(
            |(referrer, user_address, pool_id, amount, created_at)| ReferralRow {
                id: 0,
                referrer,
                user_address,
                pool_id,
                amount,
                created_at,
            },
        )
}

pub fn dataset_strategy(numeric: bool) -> impl Strategy<Value = Dataset> {
    (1usize..=5).prop_flat_map(move |pool_count| {
        prop::collection::vec(pool_fields(numeric), pool_count).prop_flat_map(move |mut pools| {
            for (index, pool) in pools.iter_mut().enumerate() {
                pool.pool_id = index as i64 + 1;
            }
            let pool_ids: Vec<i64> = pools.iter().map(|pool| pool.pool_id).collect();
            let pools_for_dataset = pools.clone();
            (
                prop::collection::vec(prediction_fields(numeric, pool_ids.clone()), 0..=14),
                prop::collection::vec(referral_fields(numeric, pool_ids), 0..=10),
            )
                .prop_map(move |(mut predictions, mut referrals)| {
                    for (index, prediction) in predictions.iter_mut().enumerate() {
                        prediction.id = index as i64 + 1;
                    }
                    for (index, referral) in referrals.iter_mut().enumerate() {
                        referral.id = index as i64 + 1;
                    }
                    Dataset {
                        pools: pools_for_dataset.clone(),
                        predictions,
                        referrals,
                    }
                })
        })
    })
}
