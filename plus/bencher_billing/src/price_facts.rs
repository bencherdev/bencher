//! What a metered subscription charges, exact to the fraction of a cent that Stripe keeps.

use std::{
    fmt,
    iter::once,
    num::{NonZeroU32, ParseIntError, TryFromIntError},
    str::FromStr,
};

use bencher_json::{PlanLevel, organization::plan::TiersMode};
use serde::{Deserialize, Serialize};
use stripe_billing::Subscription;
use stripe_product::{Price, PriceId};
use stripe_shared::{PriceTier, PriceTiersMode};
use thiserror::Error;

use crate::{PlanItemError, biller::plan_item, products::Products};

/// What a metered subscription charges for its usage, from the prices of its own items.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriceFacts {
    pub level: PlanLevel,
    /// `None` when the plan's price has no tiers.
    pub series: Option<SeriesPrice>,
    /// `None` when the subscription has no price above zero for a runner minute.
    pub runner_minute: Option<RunnerMinutePrice>,
    /// Whether the subscription is set to cancel at the end of the current period.
    pub cancel_at_period_end: bool,
}

/// Why the prices of a metered subscription cannot be read. No message holds an amount.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PriceFactsError {
    #[error("The subscription has {0}")]
    PlanItem(#[from] PlanItemError),
    #[error("The tiers of the price ({0}) are neither graduated nor volume")]
    TiersMode(String),
    #[error("The price ({0}) has a tier whose bound is not a count: {1}")]
    Bound(String, TryFromIntError),
    #[error("The price ({0}) has an amount that is not cents: {1}")]
    Amount(String, CentsError),
}

impl PriceFacts {
    /// Read `subscription`, whose item prices have their tiers expanded.
    pub(crate) fn new(
        products: &Products,
        subscription: &Subscription,
    ) -> Result<Self, PriceFactsError> {
        let items = &subscription.items.data;
        let (level, item) = plan_item(products, items)?;
        let runner_minute = items
            .iter()
            .find(|item| products.is_bare_metal(item.price.product.id()))
            .map(|item| RunnerMinutePrice::new(&item.price))
            .transpose()?
            .flatten();
        Ok(Self {
            level,
            series: SeriesPrice::new(&item.price)?,
            runner_minute,
            cancel_at_period_end: subscription.cancel_at_period_end,
        })
    }
}

/// The tiers that price an organization's active Benchmark Series.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeriesPrice {
    pub mode: TiersMode,
    /// In order of their bounds.
    pub tiers: Vec<SeriesTier>,
}

/// One tier of a [`SeriesPrice`], whose charge for each series adds to its flat one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SeriesTier {
    /// The most series the tier holds, `None` for the open tier.
    pub up_to: Option<u32>,
    pub unit_amount: Option<Cents>,
    pub flat_amount: Option<Cents>,
}

impl SeriesPrice {
    fn new(price: &Price) -> Result<Option<Self>, PriceFactsError> {
        let Some(tiers) = &price.tiers else {
            return Ok(None);
        };
        let mode = match &price.tiers_mode {
            Some(PriceTiersMode::Graduated) => TiersMode::Graduated,
            Some(PriceTiersMode::Volume) => TiersMode::Volume,
            Some(PriceTiersMode::Unknown(_) | _) | None => {
                return Err(PriceFactsError::TiersMode(price.id.to_string()));
            },
        };
        let tiers = tiers
            .iter()
            .map(|tier| SeriesTier::new(&price.id, tier))
            .collect::<Result<_, _>>()?;
        Ok(Some(Self { mode, tiers }))
    }

    /// The upper bound of every tier that has one.
    pub fn bounds(&self) -> impl Iterator<Item = u32> {
        self.tiers.iter().filter_map(|tier| tier.up_to)
    }

    /// The tier that holds `series`, and the one above it.
    pub fn tier(&self, series: u32) -> Option<(SeriesTier, Option<SeriesTier>)> {
        let mut tiers = self
            .tiers
            .iter()
            .copied()
            .skip_while(|tier| tier.up_to.is_some_and(|up_to| series > up_to));
        tiers.next().map(|tier| (tier, tiers.next()))
    }

    /// The price of `series` in a billing period, in whole cents. `None` when a volume price has
    /// no tier that holds them.
    pub fn price(&self, series: u32) -> Option<u64> {
        let picocents = match self.mode {
            TiersMode::Volume => {
                let (tier, _) = self.tier(series)?;
                tier.charge(series)
            },
            TiersMode::Graduated => {
                let floors = once(0).chain(self.bounds());
                self.tiers
                    .iter()
                    .zip(floors)
                    // The first tier charges its flat amount for no series too.
                    .filter(|(_, floor)| *floor == 0 || series > *floor)
                    .map(|(tier, floor)| {
                        let top = tier.up_to.map_or(series, |up_to| series.min(up_to));
                        tier.charge(top.saturating_sub(floor))
                    })
                    .sum()
            },
        };
        Some(whole_cents(picocents, PICO))
    }
}

impl SeriesTier {
    fn new(price_id: &PriceId, tier: &PriceTier) -> Result<Self, PriceFactsError> {
        let PriceTier {
            flat_amount,
            flat_amount_decimal,
            unit_amount,
            unit_amount_decimal,
            up_to,
        } = tier;
        let amount_error = |e| PriceFactsError::Amount(price_id.to_string(), e);
        Ok(Self {
            up_to: up_to
                .map(u32::try_from)
                .transpose()
                .map_err(|e| PriceFactsError::Bound(price_id.to_string(), e))?,
            unit_amount: Cents::read(unit_amount_decimal.as_deref(), *unit_amount)
                .map_err(amount_error)?,
            flat_amount: Cents::read(flat_amount_decimal.as_deref(), *flat_amount)
                .map_err(amount_error)?,
        })
    }

    /// What the tier charges for `series`, in 10^-12 of a cent.
    fn charge(&self, series: u32) -> u128 {
        let picocents = |amount: Option<Cents>| amount.map_or(0, |Cents(picocents)| picocents);
        picocents(self.flat_amount) + picocents(self.unit_amount) * u128::from(series)
    }
}

/// The price of bare metal: `amount` above zero for every `minutes` runner minutes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunnerMinutePrice {
    amount: Cents,
    minutes: NonZeroU32,
}

impl RunnerMinutePrice {
    /// `None` for a price of zero, or one with no per unit amount.
    fn new(price: &Price) -> Result<Option<Self>, PriceFactsError> {
        let amount = Cents::read(price.unit_amount_decimal.as_deref(), price.unit_amount)
            .map_err(|e| PriceFactsError::Amount(price.id.to_string(), e))?;
        let minutes = match &price.transform_quantity {
            Some(transform) => u32::try_from(transform.divide_by)
                .ok()
                .and_then(NonZeroU32::new),
            None => Some(NonZeroU32::MIN),
        };
        Ok(amount
            .filter(|Cents(picocents)| *picocents > 0)
            .zip(minutes)
            .map(|(amount, minutes)| Self { amount, minutes }))
    }

    /// The price of `minutes` runner minutes, in whole cents.
    pub fn price(&self, minutes: u32) -> u64 {
        let Cents(picocents) = self.amount;
        whole_cents(
            picocents * u128::from(minutes),
            PICO * u128::from(self.minutes.get()),
        )
    }
}

/// `amount` over `cent`, to the nearest whole cent, a half up, as Billing prints it.
fn whole_cents(amount: u128, cent: u128) -> u64 {
    u64::try_from((2 * amount + cent).div_euclid(2 * cent)).unwrap_or(u64::MAX)
}

/// An amount in cents, below 2^32 of them and exact to the 12 decimal places that Stripe keeps.
/// It is written as Stripe writes it: `40`, or `1.666`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Cents(u128);

/// The parts of a cent that a [`Cents`] counts.
const PICO: u128 = 1_000_000_000_000;
/// The decimal places of a [`Cents`].
const PLACES: usize = 12;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CentsError {
    #[error("{0}")]
    Digits(#[from] ParseIntError),
    #[error("more than {PLACES} decimal places")]
    Places,
}

impl Cents {
    pub fn is_zero(self) -> bool {
        let Self(picocents) = self;
        picocents == 0
    }

    /// An amount as Stripe gives it: its decimal, or else its whole cents.
    fn read(decimal: Option<&str>, cents: Option<i64>) -> Result<Option<Self>, CentsError> {
        match (decimal, cents) {
            (Some(decimal), _) => decimal.parse().map(Some),
            (None, Some(cents)) => cents.to_string().parse().map(Some),
            (None, None) => Ok(None),
        }
    }
}

impl FromStr for Cents {
    type Err = CentsError;

    fn from_str(decimal: &str) -> Result<Self, Self::Err> {
        let (whole, fraction) = decimal.split_once('.').unwrap_or((decimal, ""));
        if fraction.len() > PLACES {
            return Err(CentsError::Places);
        }
        let whole: u32 = whole.parse()?;
        let fraction: u64 = format!("{fraction:0<PLACES$}").parse()?;
        Ok(Self(u128::from(whole) * PICO + u128::from(fraction)))
    }
}

impl fmt::Display for Cents {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let Self(picocents) = self;
        let whole = picocents.div_euclid(PICO);
        let fraction = format!("{:0>PLACES$}", picocents.rem_euclid(PICO));
        match fraction.trim_end_matches('0') {
            "" => write!(f, "{whole}"),
            fraction => write!(f, "{whole}.{fraction}"),
        }
    }
}

impl TryFrom<String> for Cents {
    type Error = CentsError;

    fn try_from(decimal: String) -> Result<Self, Self::Error> {
        decimal.parse()
    }
}

impl From<Cents> for String {
    fn from(cents: Cents) -> Self {
        cents.to_string()
    }
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::{
        Cents, CentsError, NonZeroU32, RunnerMinutePrice, SeriesPrice, SeriesTier, TiersMode,
    };

    fn cents(decimal: &str) -> Cents {
        decimal.parse().unwrap()
    }

    /// A tier up to `up_to`, with its flat amount and its amount for each series.
    fn tier(up_to: Option<u32>, flat: Option<&str>, unit: Option<&str>) -> SeriesTier {
        SeriesTier {
            up_to,
            unit_amount: unit.map(cents),
            flat_amount: flat.map(cents),
        }
    }

    // The cases of the console's estimate, `billing.test.ts`, then each edge of a tier.
    //
    // Kills: a bound that belongs to the next tier, a volume price added up as a graduated one or
    // the other way round, a flat amount or a series left out, a first tier that charges nothing for
    // no series, and a fraction of a cent dropped before the sum or rounded down at a half.
    #[test]
    fn a_count_costs_what_billing_shows() {
        use TiersMode::{Graduated, Volume};

        let pro = [
            tier(Some(250), Some("10000"), None),
            tier(Some(375), Some("15000"), None),
            tier(Some(500), Some("20000"), None),
            tier(None, None, Some("40")),
        ];
        let deal = [
            tier(Some(1_000), Some("250000"), None),
            tier(None, None, Some("40")),
        ];
        let overage = [
            tier(Some(100), Some("1000"), None),
            tier(None, None, Some("5")),
        ];
        let per_series = [
            tier(Some(100), None, Some("10")),
            tier(Some(200), Some("100"), Some("8")),
            tier(None, None, Some("1")),
        ];
        let fraction = [tier(None, None, Some("0.125"))];
        let bounded = [tier(Some(100), Some("5000"), None)];
        for (mode, tiers, series, price) in [
            (Volume, &pro[..], 212, Some(10_000)),
            (Volume, &pro, 300, Some(15_000)),
            (Volume, &pro, 500, Some(20_000)),
            (Volume, &pro, 501, Some(20_040)),
            (Volume, &pro, 512, Some(20_480)),
            (Graduated, &deal, 812, Some(250_000)),
            (Graduated, &deal, 1_000, Some(250_000)),
            (Graduated, &deal, 1_200, Some(258_000)),
            (Volume, &overage, 200, Some(1_000)),
            (Volume, &pro, 0, Some(10_000)),
            (Volume, &pro, 250, Some(10_000)),
            (Volume, &pro, 251, Some(15_000)),
            (Graduated, &deal, 0, Some(250_000)),
            (Graduated, &deal, 1_001, Some(250_040)),
            (Volume, &per_series, 100, Some(1_000)),
            (Volume, &per_series, 101, Some(908)),
            (Volume, &per_series, 201, Some(201)),
            (Graduated, &per_series, 100, Some(1_000)),
            (Graduated, &per_series, 101, Some(1_108)),
            (Graduated, &per_series, 201, Some(1_901)),
            (Volume, &fraction, 3, Some(0)),
            (Volume, &fraction, 4, Some(1)),
            (Volume, &fraction, 11, Some(1)),
            (Graduated, &fraction, 12, Some(2)),
            (Volume, &bounded, 101, None),
            (Graduated, &bounded, 101, Some(5_000)),
        ] {
            let tiers = tiers.to_vec();
            assert_eq!(
                SeriesPrice { mode, tiers }.price(series),
                price,
                "{mode:?} {series}"
            );
        }
    }

    // Kills: a rate rounded before it is multiplied, a half cent rounded down, and a price for a
    // number of minutes read as the price of each.
    #[test]
    fn minutes_cost_what_billing_shows() {
        for (amount, per, minutes, price) in [
            ("1.666", 1, 0, 0),
            ("1.666", 1, 6_002, 9_999),
            ("1.666", 1, 6_003, 10_001),
            ("1.666", 1, 250, 417),
            ("1.6666666667", 1, 6_000, 10_000),
            ("3.3333333333", 1, 2_400, 8_000),
            ("200", 60, 2_399, 7_997),
            ("200", 60, 2_400, 8_000),
            (
                "4294967295.999999999999",
                1,
                u32::MAX,
                u64::MAX - u64::from(u32::MAX),
            ),
        ] {
            let runner_minute = RunnerMinutePrice {
                amount: cents(amount),
                minutes: NonZeroU32::new(per).unwrap(),
            };
            assert_eq!(
                runner_minute.price(minutes),
                price,
                "{minutes} at {amount} for {per}"
            );
        }
    }

    // Kills: an amount that changes in the database, or one that is not cents taken for another.
    #[test]
    fn cents_keep_every_place() {
        for amount in ["0", "40", "1.666", "0.000000000001", "4294967295.5"] {
            let json = serde_json::to_string(&cents(amount)).unwrap();
            assert_eq!(json, format!("\"{amount}\""));
            assert_eq!(serde_json::from_str::<Cents>(&json).unwrap(), cents(amount));
        }
        assert_eq!(cents("40.10"), cents("40.1"));
        assert_eq!("0.0000000000001".parse::<Cents>(), Err(CentsError::Places));
        for amount in ["", ".5", "-1", "-0.5", "1.-5", "1e3", "4294967296", "1.2.3"] {
            assert!(
                matches!(amount.parse::<Cents>(), Err(CentsError::Digits(_))),
                "{amount}"
            );
        }
    }
}
