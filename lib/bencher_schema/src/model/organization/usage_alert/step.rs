//! The marks of an organization's usage, and the step that its usage takes past them.
//!
//! A mark is a level of usage that sends one usage alert: 80% of a price tier's upper bound and the
//! bound itself for active Benchmark Series, and 80% and 100% of a dollar amount for bare metal.

use std::{
    iter::once,
    num::{NonZeroU32, NonZeroU64},
};

use bencher_billing::{PriceFacts, SeriesPrice, SeriesTier};
use bencher_json::{JsonBareMetalAlert, organization::plan::TiersMode};
use serde::{Deserialize, Serialize};

/// An organization's usage in a billing period, beside what sets its marks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Usage<'a> {
    Series {
        active_series: u32,
        price: &'a SeriesPrice,
    },
    /// Both in whole cents.
    BareMetal { used: u64, amount: u64 },
}

/// A level of usage: a count of active Benchmark Series, or whole cents of bare metal.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, diesel::FromSqlRow, diesel::AsExpression,
)]
#[diesel(sql_type = diesel::sql_types::BigInt)]
pub struct Mark(u64);

/// What the billing period already has of a kind of usage: its highest mark, and how many alerts.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, diesel::Queryable)]
pub struct Recorded {
    pub highest: Option<Mark>,
    pub alerts: i64,
}

/// The most alerts on bare metal that a billing period records. Its marks follow an amount that a
/// Leader can change at any time, where those of Benchmark Series come from the price alone.
const MAX_BARE_METAL_ALERTS: i64 = 20;

/// What a usage alert says about the usage and its price, where every price is in whole cents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UsageFacts {
    Series(Box<SeriesFacts>),
    BareMetal(BareMetalFacts),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesFacts {
    pub active_series: u32,
    /// The upper bound of the tier that the count nears, or of the highest one it passed.
    pub bound: u32,
    /// The price of the count.
    pub price: u64,
    /// The price at the lowest bound the count passed. `None` when it only nears `bound`.
    pub price_before: Option<u64>,
    pub mode: TiersMode,
    /// The tier that holds the count.
    pub tier: SeriesTier,
    /// The tier above it. `None` when that is the open tier.
    pub next: Option<NextTier>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NextTier {
    pub tier: SeriesTier,
    /// The price of the fewest series that reach the tier.
    pub price: u64,
}

/// At `amount` or above it, the usage has reached the amount. Below, it nears it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BareMetalFacts {
    pub used: u64,
    pub amount: u64,
}

impl Usage<'_> {
    /// The highest mark that the usage has reached, and what its alert says, when it is higher than
    /// every mark already `recorded` for the billing period. Bare metal has none once the period has
    /// [`MAX_BARE_METAL_ALERTS`].
    pub fn step(self, recorded: Recorded) -> Option<(Mark, UsageFacts)> {
        let Recorded { highest, alerts } = recorded;
        let is_new = |mark: Mark| highest.is_none_or(|highest| mark > highest);
        match self {
            Self::Series {
                active_series,
                price,
            } => series_step(active_series, price, is_new)
                .map(|(mark, facts)| (mark, UsageFacts::Series(Box::new(facts)))),
            Self::BareMetal { used, amount } => once(Mark(amount))
                .chain(Mark::near(amount, 0))
                .find(|mark| used >= mark.0)
                .filter(|mark| is_new(*mark) && alerts < MAX_BARE_METAL_ALERTS)
                .map(|mark| (mark, UsageFacts::BareMetal(BareMetalFacts { used, amount }))),
        }
    }
}

/// A price step is never skipped: when the new marks include a bound, the alert is about the
/// highest such bound, whatever the highest mark is.
fn series_step(
    active_series: u32,
    price: &SeriesPrice,
    is_new: impl Fn(Mark) -> bool,
) -> Option<(Mark, SeriesFacts)> {
    let mut passed = price
        .bounds()
        .filter(|bound| active_series > *bound && is_new(Mark::from(*bound)));
    let lowest_passed = passed.next();
    let highest_passed = passed.last().or(lowest_passed);
    let near = once(0)
        .chain(price.bounds())
        .zip(price.bounds())
        .filter_map(|(below, bound)| {
            Mark::near(bound.into(), below.into()).map(|mark| (mark, bound))
        })
        .filter(|(mark, _)| u64::from(active_series) >= mark.0 && is_new(*mark))
        .last();
    let mark = highest_passed
        .map(Mark::from)
        .max(near.map(|(mark, _)| mark))?;
    let bound = highest_passed.or(near.map(|(_, bound)| bound))?;

    let (tier, next) = price.tier(active_series)?;
    let next = next.zip(tier.up_to).and_then(|(tier, below)| {
        let price = price.price(below.saturating_add(1))?;
        Some(NextTier { tier, price })
    });
    Some((
        mark,
        SeriesFacts {
            active_series,
            bound,
            price: price.price(active_series)?,
            price_before: lowest_passed.and_then(|bound| price.price(bound)),
            mode: price.mode,
            tier,
            next,
        },
    ))
}

impl Mark {
    /// 80% of `level`, the first whole number at or above it. `None` when that is no higher than
    /// `below`, the level before it, or is `level` itself.
    fn near(level: u64, below: u64) -> Option<Self> {
        let near = level - level.div_euclid(5);
        (below < near && near < level).then_some(Self(near))
    }
}

impl From<u32> for Mark {
    fn from(level: u32) -> Self {
        Self(level.into())
    }
}

/// The amount of bare metal, in whole cents, that a plan with these prices alerts on, when it has
/// `active_series` in the billing period.
pub fn bare_metal_amount(
    alert: JsonBareMetalAlert,
    price_facts: &PriceFacts,
    active_series: u32,
) -> Option<u64> {
    match alert {
        JsonBareMetalAlert::Tier => tier_price(price_facts.series.as_ref()?, active_series),
        JsonBareMetalAlert::Amount(amount) => {
            Some(NonZeroU64::from(NonZeroU32::from(amount)).get())
        },
        JsonBareMetalAlert::Never => None,
    }
}

/// The price at the upper bound of the tier that holds `active_series`, or of the last tier with a
/// bound for more series than that. `None` for a tier that is free.
fn tier_price(price: &SeriesPrice, active_series: u32) -> Option<u64> {
    let bound = price
        .bounds()
        .find(|bound| active_series <= *bound)
        .or_else(|| price.bounds().last())?;
    price.price(bound).filter(|cents| *cents > 0)
}

impl<DB> diesel::serialize::ToSql<diesel::sql_types::BigInt, DB> for Mark
where
    DB: diesel::backend::Backend,
    for<'a> i64: diesel::serialize::ToSql<diesel::sql_types::BigInt, DB>
        + Into<<DB::BindCollector<'a> as diesel::query_builder::BindCollector<'a, DB>>::Buffer>,
{
    fn to_sql<'b>(
        &'b self,
        out: &mut diesel::serialize::Output<'b, '_, DB>,
    ) -> diesel::serialize::Result {
        out.set_value(i64::try_from(self.0)?);
        Ok(diesel::serialize::IsNull::No)
    }
}

impl<DB> diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB> for Mark
where
    DB: diesel::backend::Backend,
    i64: diesel::deserialize::FromSql<diesel::sql_types::BigInt, DB>,
{
    fn from_sql(bytes: DB::RawValue<'_>) -> diesel::deserialize::Result<Self> {
        Ok(Self(i64::from_sql(bytes)?.try_into()?))
    }
}

#[cfg(test)]
mod tests {
    use bencher_json::PlanLevel;
    use pretty_assertions::assert_eq;
    use serde_json::json;

    use super::{
        BareMetalFacts, JsonBareMetalAlert, MAX_BARE_METAL_ALERTS, Mark, NonZeroU32, PriceFacts,
        Recorded, SeriesPrice, SeriesTier, TiersMode, Usage, UsageFacts, bare_metal_amount,
    };

    /// A tier up to `up_to`, with its flat amount and its amount for each series in cents.
    fn tier(up_to: Option<u32>, flat: Option<&str>, unit: Option<&str>) -> SeriesTier {
        let cents = |amount: &str| amount.parse().unwrap();
        SeriesTier {
            up_to,
            unit_amount: unit.map(cents),
            flat_amount: flat.map(cents),
        }
    }

    fn volume(tiers: &[SeriesTier]) -> SeriesPrice {
        SeriesPrice {
            mode: TiersMode::Volume,
            tiers: tiers.to_vec(),
        }
    }

    fn graduated(tiers: &[SeriesTier]) -> SeriesPrice {
        SeriesPrice {
            mode: TiersMode::Graduated,
            tiers: tiers.to_vec(),
        }
    }

    /// Pro's price.
    fn pro() -> SeriesPrice {
        volume(&[
            tier(Some(250), Some("10000"), None),
            tier(Some(375), Some("15000"), None),
            tier(Some(500), Some("20000"), None),
            tier(None, None, Some("40")),
        ])
    }

    /// Tiers with these bounds and an open one above them.
    fn bounded(bounds: &[u32]) -> SeriesPrice {
        let mut tiers = bounds
            .iter()
            .map(|bound| tier(Some(*bound), Some("10000"), None))
            .collect::<Vec<_>>();
        tiers.push(tier(None, None, Some("40")));
        volume(&tiers)
    }

    /// The alerts of a billing period in which the count takes each value of `counts` in turn: the
    /// mark, the bound, and the price before.
    fn alerts(price: &SeriesPrice, counts: &[u32]) -> Vec<(u64, u32, Option<u64>)> {
        let mut recorded = Recorded::default();
        let mut alerts = Vec::new();
        for active_series in counts.iter().copied() {
            let usage = Usage::Series {
                active_series,
                price,
            };
            if let Some((mark, UsageFacts::Series(facts))) = usage.step(recorded) {
                alerts.push((mark.0, facts.bound, facts.price_before));
                recorded.highest = Some(mark);
            }
        }
        alerts
    }

    /// The mark of the first check of a billing period, at this count.
    fn mark(price: &SeriesPrice, active_series: u32) -> Option<u64> {
        alerts(price, &[active_series])
            .first()
            .map(|(mark, ..)| *mark)
    }

    // Kills: an 80% mark one series late or early, a bound passed at the bound itself, and a mark
    // above the last bound.
    #[test]
    fn each_pro_edge_from_both_sides() {
        let pro = pro();
        for (active_series, expected) in [
            (0, None),
            (199, None),
            (200, Some(200)),
            (250, Some(200)),
            (251, Some(250)),
            (299, Some(250)),
            (300, Some(300)),
            (375, Some(300)),
            (376, Some(375)),
            (399, Some(375)),
            (400, Some(400)),
            (500, Some(400)),
            (501, Some(500)),
            (50_000, Some(500)),
        ] {
            assert_eq!(mark(&pro, active_series), expected, "{active_series}");
        }
    }

    // Kills: an 80% mark at or below the bound before it, one that is the bound itself, which would
    // hide the bound, and a mark for a price with no bounded tier.
    #[test]
    fn a_deal_has_the_marks_of_its_own_tiers() {
        for (bounds, edges) in [
            (
                &[1_000][..],
                &[
                    (799, None),
                    (800, Some(800)),
                    (1_000, Some(800)),
                    (1_001, Some(1_000)),
                ][..],
            ),
            // 80% of 300 is 240, below 250.
            (
                &[250, 300],
                &[(250, Some(200)), (300, Some(250)), (301, Some(300))],
            ),
            // 80% of 250 is 200, the bound before it.
            (
                &[200, 250],
                &[(160, Some(160)), (200, Some(160)), (201, Some(200))],
            ),
            // 80% of 313 is 250.4, the next count after 250.
            (
                &[250, 313],
                &[(250, Some(200)), (251, Some(251)), (314, Some(313))],
            ),
            (&[4], &[(4, None), (5, Some(4))]),
            (&[], &[(1, None), (1_000_000, None)]),
        ] {
            for (active_series, expected) in edges.iter().copied() {
                assert_eq!(
                    mark(&bounded(bounds), active_series),
                    expected,
                    "{active_series} of {bounds:?}"
                );
            }
        }
        assert_eq!(mark(&volume(&[]), 1_000_000), None);
    }

    // Kills: an alert for a mark at or below one recorded, a second alert for the marks passed at
    // once, a price step left out when a higher mark than its bound is reached at once, a bound other
    // than the highest passed, and a price before that is not the one at the lowest bound passed.
    #[test]
    fn a_period_sends_one_alert_for_each_step_up() {
        let pro = pro();
        for (counts, expected) in [
            // One count after another, each edge once.
            (
                &[199, 200, 201, 250, 251, 300, 376, 400, 501, 9_000][..],
                &[
                    (200, 250, None),
                    (250, 250, Some(10_000)),
                    (300, 375, None),
                    (375, 375, Some(15_000)),
                    (400, 500, None),
                    (500, 500, Some(20_000)),
                ][..],
            ),
            // A fall and a rise.
            (&[260, 190, 210, 260], &[(250, 250, Some(10_000))]),
            (&[240, 310], &[(200, 250, None), (300, 250, Some(10_000))]),
            (&[190, 420], &[(400, 375, Some(10_000))]),
            (
                &[310, 501],
                &[(300, 250, Some(10_000)), (500, 500, Some(15_000))],
            ),
        ] {
            assert_eq!(alerts(&pro, counts), expected, "{counts:?}");
        }
        // 200 is a bound and 80% of the next one, and it is passed only above it.
        assert_eq!(
            alerts(&bounded(&[200, 250]), &[160, 200, 201, 250, 251]),
            [
                (160, 200, None),
                (200, 200, Some(10_000)),
                (250, 250, Some(10_000)),
            ]
        );
        // One new series passes 250 and reaches 80% of 313.
        assert_eq!(
            alerts(&bounded(&[250, 313]), &[250, 251, 260]),
            [(200, 250, None), (251, 250, Some(10_000))]
        );
    }

    // Kills: a limit on the alerts of Benchmark Series.
    #[test]
    fn the_limit_of_bare_metal_holds_back_no_series_step() {
        let usage = Usage::Series {
            active_series: 200,
            price: &pro(),
        };
        let recorded = Recorded {
            highest: None,
            alerts: MAX_BARE_METAL_ALERTS,
        };
        let (mark, _) = usage.step(recorded).unwrap();
        assert_eq!(mark, Mark(200));
    }

    /// Bare metal's alert once `recorded` is, as its mark and whether the amount is reached.
    fn bare_metal(used: u64, amount: u64, recorded: Option<u64>) -> Option<(u64, bool)> {
        let (mark, facts) = Usage::BareMetal { used, amount }.step(Recorded {
            highest: recorded.map(Mark),
            alerts: 0,
        })?;
        assert_eq!(
            facts,
            UsageFacts::BareMetal(BareMetalFacts { used, amount })
        );
        Some((mark.0, used >= amount))
    }

    // Kills: a mark one cent late or early, an amount passed only above it, an 80% mark after the
    // amount is reached, and an alert for the marks of a new amount at or below one recorded.
    #[test]
    fn bare_metal_alerts_at_80_percent_and_at_the_amount() {
        for (used, amount, recorded, expected) in [
            (0, 10_000, None, None),
            (7_999, 10_000, None, None),
            (8_000, 10_000, None, Some((8_000, false))),
            (9_999, 10_000, None, Some((8_000, false))),
            (9_999, 10_000, Some(8_000), None),
            (10_000, 10_000, Some(8_000), Some((10_000, true))),
            (10_001, 10_000, None, Some((10_000, true))),
            (90_000, 10_000, Some(10_000), None),
            // The amount rises with the tier.
            (11_999, 15_000, Some(10_000), None),
            (12_000, 15_000, Some(10_000), Some((12_000, false))),
            // The amount moves below the usage.
            (12_000, 10_000, None, Some((10_000, true))),
            (12_000, 5_000, Some(10_000), None),
            // 80% of 9,999 is 7,999.2.
            (7_999, 9_999, None, None),
            (8_000, 9_999, None, Some((8_000, false))),
            // The 80% mark of the smallest amounts is the amount.
            (2, 3, None, None),
            (3, 3, None, Some((3, true))),
        ] {
            assert_eq!(
                bare_metal(used, amount, recorded),
                expected,
                "{used} of {amount} once {recorded:?}"
            );
        }
    }

    fn amount(alert: JsonBareMetalAlert, series: Option<SeriesPrice>, count: u32) -> Option<u64> {
        let price_facts = PriceFacts {
            level: PlanLevel::Pro,
            series,
            runner_minute: None,
            cancel_at_period_end: false,
        };
        bare_metal_amount(alert, &price_facts, count)
    }

    // The cases of the console's tier price, `tierPrice.test.ts`, which Billing shows beside the
    // choice.
    //
    // Kills: a price at the count rather than at the tier's bound, a bound that belongs to the next
    // tier, a price that follows the count above the last bound, and a volume price added up as a
    // graduated one or the other way round.
    #[test]
    fn the_default_amount_is_the_price_billing_shows() {
        let steps = graduated(&[
            tier(Some(250), Some("10000"), None),
            tier(Some(375), Some("5000"), None),
            tier(Some(500), Some("5000"), None),
            tier(None, None, Some("40")),
        ]);
        let per_series = [
            tier(Some(100), None, Some("10")),
            tier(Some(200), Some("100"), Some("8")),
            tier(None, None, Some("1")),
        ];
        for (price, count, expected) in [
            (pro(), 0, 10_000),
            (pro(), 249, 10_000),
            (pro(), 250, 10_000),
            (pro(), 251, 15_000),
            (pro(), 375, 15_000),
            (pro(), 376, 20_000),
            (pro(), 500, 20_000),
            (pro(), 501, 20_000),
            (pro(), 5_000, 20_000),
            (steps.clone(), 0, 10_000),
            (steps.clone(), 250, 10_000),
            (steps.clone(), 251, 15_000),
            (steps.clone(), 500, 20_000),
            (steps, 501, 20_000),
            (volume(&per_series), 50, 1_000),
            (volume(&per_series), 101, 1_700),
            (volume(&per_series), 201, 1_700),
            (graduated(&per_series), 50, 1_000),
            (graduated(&per_series), 101, 1_900),
            (graduated(&per_series), 201, 1_900),
            (volume(&[tier(Some(100), Some("5000"), None)]), 101, 5_000),
        ] {
            assert_eq!(
                amount(JsonBareMetalAlert::Tier, Some(price.clone()), count),
                Some(expected),
                "{count} of {price:?}"
            );
        }
        for tiers in [
            None,
            Some(vec![]),
            Some(vec![tier(None, None, Some("40"))]),
            Some(vec![
                tier(Some(250), Some("0"), None),
                tier(None, None, Some("40")),
            ]),
        ] {
            for mode in [TiersMode::Volume, TiersMode::Graduated] {
                let price = tiers.clone().map(|tiers| SeriesPrice { mode, tiers });
                assert_eq!(amount(JsonBareMetalAlert::Tier, price, 100), None);
            }
        }
    }

    // Kills: a set amount that needs a tier, and an alert that is off but has an amount.
    #[test]
    fn a_set_amount_needs_no_tier() {
        let set = JsonBareMetalAlert::Amount(NonZeroU32::new(30_000).unwrap().into());
        for series in [None, Some(pro())] {
            assert_eq!(amount(set, series.clone(), 251), Some(30_000));
            assert_eq!(amount(JsonBareMetalAlert::Never, series, 251), None);
        }
    }

    // What the alert says for each step, as the database keeps it: the usage, the bound, the price of
    // the count, the price before, the tier that holds the count, and the one above it.
    #[test]
    fn an_alert_says_what_the_step_costs() {
        let deal = graduated(&[
            tier(Some(1_000), Some("250000"), None),
            tier(None, None, Some("12.5")),
        ]);
        let per_series = volume(&[
            tier(Some(100), None, Some("10")),
            tier(Some(200), Some("100"), Some("8")),
            tier(None, None, Some("1")),
        ]);
        for (price, active_series, expected) in [
            (
                pro(),
                203,
                json!({
                    "bound": 250, "price": 10_000, "price_before": null, "mode": "volume",
                    "tier": { "up_to": 250, "unit_amount": null, "flat_amount": "10000" },
                    "next": {
                        "tier": { "up_to": 375, "unit_amount": null, "flat_amount": "15000" },
                        "price": 15_000,
                    },
                }),
            ),
            (
                pro(),
                410,
                json!({
                    "bound": 375, "price": 20_000, "price_before": 10_000, "mode": "volume",
                    "tier": { "up_to": 500, "unit_amount": null, "flat_amount": "20000" },
                    "next": {
                        "tier": { "up_to": null, "unit_amount": "40", "flat_amount": null },
                        "price": 20_040,
                    },
                }),
            ),
            (
                pro(),
                512,
                json!({
                    "bound": 500, "price": 20_480, "price_before": 10_000, "mode": "volume",
                    "tier": { "up_to": null, "unit_amount": "40", "flat_amount": null },
                    "next": null,
                }),
            ),
            (
                deal,
                1_003,
                json!({
                    "bound": 1_000, "price": 250_038, "price_before": 250_000, "mode": "graduated",
                    "tier": { "up_to": null, "unit_amount": "12.5", "flat_amount": null },
                    "next": null,
                }),
            ),
            (
                per_series,
                90,
                json!({
                    "bound": 100, "price": 900, "price_before": null, "mode": "volume",
                    "tier": { "up_to": 100, "unit_amount": "10", "flat_amount": null },
                    "next": {
                        "tier": { "up_to": 200, "unit_amount": "8", "flat_amount": "100" },
                        "price": 908,
                    },
                }),
            ),
        ] {
            let usage = Usage::Series {
                active_series,
                price: &price,
            };
            let (_, facts) = usage.step(Recorded::default()).unwrap();
            let mut expected = expected;
            expected["kind"] = json!("series");
            expected["active_series"] = json!(active_series);
            assert_eq!(serde_json::to_value(facts).unwrap(), expected);
        }
        let (_, facts) = Usage::BareMetal {
            used: 10_001,
            amount: 10_000,
        }
        .step(Recorded::default())
        .unwrap();
        assert_eq!(
            serde_json::to_value(facts).unwrap(),
            json!({ "kind": "bare_metal", "used": 10_001, "amount": 10_000 })
        );
    }
}
