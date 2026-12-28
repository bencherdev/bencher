#![cfg(feature = "plus")]

use std::fmt;

use bencher_billing::{Cents, SeriesTier};
use bencher_json::{
    BENCHER_CALENDLY_URL, Jwt, OrganizationSlug, PlanLevel, ResourceName,
    organization::plan::TiersMode,
};
use chrono::NaiveDate;
use slog::Logger;
use url::Url;

use super::{
    Button, FmtBody,
    alert_digest::{console_link, unsubscribe_url},
    escape, inline_css, one_line,
};
use crate::model::organization::usage_alert::{
    BareMetalFacts, NextTier, SeriesFacts, UsageAlertFacts, UsageFacts,
};

const BILLING: &str = "Billing";
const UNSUBSCRIBE: &str = "Unsubscribe from usage alerts";
const GET_IN_TOUCH: &str = "Get in touch";
/// The rest of the sentence that [`GET_IN_TOUCH`] starts.
const ABOUT_ENTERPRISE: &str = "about an Enterprise plan.";
/// The fewest days of a period that shows its years, as its 2 dates can be the same day of the
/// year.
const YEAR: i64 = 360;

/// A usage alert: what the usage is, what it costs, and where to see it or turn the alerts off.
pub struct UsageAlertBody {
    organization: String,
    /// The first and last dates of the billing period, in the reader's time zone.
    period: [NaiveDate; 2],
    facts: UsageAlertFacts,
    billing_url: Url,
    /// The page whose one press turns usage alerts off, with the token in its fragment.
    unsubscribe_url: Url,
}

impl UsageAlertBody {
    pub fn new(
        console_url: &Url,
        organization: &ResourceName,
        slug: &OrganizationSlug,
        period: [NaiveDate; 2],
        facts: UsageAlertFacts,
        token: &Jwt,
    ) -> Self {
        Self {
            organization: one_line(organization.as_ref()),
            period,
            facts,
            billing_url: console_link(
                console_url,
                &format!("/console/organizations/{slug}/billing"),
            ),
            unsubscribe_url: unsubscribe_url(console_url, token),
        }
    }

    pub fn subject(&self) -> String {
        let Self {
            organization,
            facts,
            ..
        } = self;
        match &facts.usage {
            UsageFacts::Series(series) => {
                let bound = count(series.bound);
                if has_passed(series) {
                    format!("{organization} has passed {bound} Benchmark Series")
                } else {
                    let active_series = count(series.active_series);
                    format!("{organization} is at {active_series} of {bound} Benchmark Series")
                }
            },
            UsageFacts::BareMetal(bare_metal) => {
                let amount = dollars(bare_metal.amount);
                if has_reached(bare_metal) {
                    format!("{organization} has used {amount} of bare metal")
                } else {
                    let used = dollars(bare_metal.used);
                    format!("{organization} has used {used} of {amount} of bare metal")
                }
            },
        }
    }

    /// Every sentence of the email, in 1 paragraph.
    fn paragraph(&self) -> String {
        let statement = self.statement();
        if self.offers_enterprise() {
            format!("{statement} {GET_IN_TOUCH} {ABOUT_ENTERPRISE}")
        } else {
            statement
        }
    }

    /// The paragraph without its offer of an Enterprise plan.
    fn statement(&self) -> String {
        let UsageAlertFacts { trial, usage, .. } = &self.facts;
        let mut sentences = vec![self.usage()];
        if *trial {
            sentences.push("Nothing is charged for the trial.".to_owned());
        }
        match usage {
            UsageFacts::Series(series) => {
                if self.has_price() {
                    sentences.extend(series_price(series, *trial));
                }
            },
            UsageFacts::BareMetal(bare_metal) => {
                if !has_reached(bare_metal) {
                    sentences.push(format!(
                        "This alert is set at {}.",
                        dollars(bare_metal.amount)
                    ));
                }
            },
        }
        sentences.join(" ")
    }

    /// Whether the plan has a price to give: a trial that ends the plan has none after it.
    fn has_price(&self) -> bool {
        !(self.facts.trial && self.facts.cancel_at_period_end)
    }

    /// Whether the email offers an Enterprise plan, as it does for a Pro count past every bound.
    fn offers_enterprise(&self) -> bool {
        let UsageFacts::Series(series) = &self.facts.usage else {
            return false;
        };
        self.has_price() && self.facts.level == PlanLevel::Pro && series.tier.up_to.is_none()
    }

    /// What the organization used, and in which billing period.
    fn usage(&self) -> String {
        let Self {
            organization,
            period: [start, end],
            facts,
            ..
        } = self;
        let used = match &facts.usage {
            UsageFacts::Series(series) => {
                format!(
                    "has {} active Benchmark Series",
                    count(series.active_series)
                )
            },
            UsageFacts::BareMetal(bare_metal) => {
                format!(
                    "has used {} of bare metal",
                    dollars_and_cents(bare_metal.used)
                )
            },
        };
        let date = if (*end - *start).num_days() < YEAR {
            "%b %-d"
        } else {
            "%b %-d, %Y"
        };
        format!(
            "{organization} {used} in the billing period {} to {}.",
            start.format(date),
            end.format(date)
        )
    }

    /// The HTML before its styles are inlined, with every value escaped.
    fn template(&self) -> String {
        let button = Button {
            text: BILLING.to_owned(),
            url: self.billing_url.to_string(),
        };
        let offer = if self.offers_enterprise() {
            format!(" <a href=\"{BENCHER_CALENDLY_URL}\">{GET_IN_TOUCH}</a> {ABOUT_ENTERPRISE}")
        } else {
            String::new()
        };
        format!(
            "<!doctype html>
<html>
  <head>
    <meta charset=\"utf-8\" />
    <meta name=\"viewport\" content=\"width=device-width, initial-scale=1, shrink-to-fit=no\" />
    <title>{subject}</title>
  </head>
  <body>
    <section class=\"section\">
    <div class=\"container\">
    <div class=\"box\">
      <div class=\"columns is-centered\">
        <div class=\"column\">
          <h1 class=\"title\">{subject}</h1>
          <div class=\"content\">
            <p>{statement}{offer}</p>
          </div>{button}
          <hr/>
          <div class=\"content has-text-centered\">
            <p><a href=\"{unsubscribe_url}\">{UNSUBSCRIBE}</a></p>
          </div>
        </div>
      </div>
    </div>
    </div>
    </section>
  </body>
</html>
",
            subject = escape(&self.subject()),
            statement = escape(&self.statement()),
            button = button.template(),
            unsubscribe_url = escape(self.unsubscribe_url.as_str()),
        )
    }
}

// Never prints the unsubscribe link, which carries its token, or a figure.
impl fmt::Debug for UsageAlertBody {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UsageAlertBody").finish_non_exhaustive()
    }
}

impl FmtBody for UsageAlertBody {
    fn text(&self) -> String {
        let booking = if self.offers_enterprise() {
            format!("{GET_IN_TOUCH}: {BENCHER_CALENDLY_URL}\n")
        } else {
            String::new()
        };
        format!(
            "{subject}\n\n{paragraph}\n\n{BILLING}: {billing_url}\n{booking}{UNSUBSCRIBE}: {unsubscribe_url}\n",
            subject = self.subject(),
            paragraph = self.paragraph(),
            billing_url = self.billing_url,
            unsubscribe_url = self.unsubscribe_url,
        )
    }

    fn html(&self, log: &Logger) -> String {
        inline_css(log, self.template())
    }
}

/// Whether the count is past the bound that its alert names, and not only near it.
fn has_passed(series: &SeriesFacts) -> bool {
    series.active_series > series.bound
}

fn has_reached(bare_metal: &BareMetalFacts) -> bool {
    bare_metal.used >= bare_metal.amount
}

/// What the Benchmark Series cost, and what they cost past the next bound. In the trial, the price
/// is the one after it.
fn series_price(series: &SeriesFacts, trial: bool) -> Vec<String> {
    let SeriesFacts {
        active_series,
        bound,
        price,
        price_before,
        mode,
        tier,
        next,
    } = series;
    let at = count(*active_series);
    let bound = count(*bound);
    let price = dollars(*price);
    let charge = Charge::new(*mode, tier);

    if !has_passed(series) {
        // A tier that charges for each series has the price of the count alone.
        let now = match (charge, trial) {
            (Charge::Flat, false) => {
                format!("Up to {bound}, the Benchmark Series price is {price}.")
            },
            (Charge::Flat, true) => {
                format!("After the trial, the Benchmark Series price is {price} up to {bound}.")
            },
            (_, false) => format!("At {at}, the Benchmark Series price is {price}."),
            (_, true) => format!("After the trial, the Benchmark Series price is {price} at {at}."),
        };
        let above = next.as_ref().map(|NextTier { tier, price }| {
            let price = dollars(*price);
            let costs = match Charge::new(*mode, tier) {
                Charge::Flat => format!("it is {price} for the period"),
                Charge::Series(series) => series,
                Charge::FlatAndSeries(series) => format!("it starts at {price}, and {series}"),
            };
            format!("Above {bound}, {costs}.")
        });
        return [Some(now), above].into_iter().flatten().collect();
    }

    let was = price_before
        .filter(|before| *before < series.price)
        .map_or_default(|before| format!(", up from {}", dollars(before)));
    let flat = if trial {
        format!("After the trial, the Benchmark Series price is {price} at {at}.")
    } else {
        format!("The Benchmark Series price for the period is now {price}{was}.")
    };
    let mut sentences = match charge {
        Charge::Flat => vec![flat],
        Charge::Series(series) => vec![if trial {
            format!(
                "Above {bound}, {series}, so after the trial the Benchmark Series price is {price} at {at}."
            )
        } else {
            format!(
                "Above {bound}, {series}, so the Benchmark Series price for the period is now {price}."
            )
        }],
        Charge::FlatAndSeries(series) => vec![flat, format!("Above {bound}, {series}.")],
    };
    if let (Some(up_to), Some(_)) = (tier.up_to, next) {
        sentences.push(format!("The next tier starts above {}.", count(up_to)));
    }
    sentences
}

/// What a tier charges, with its charge for each series in words.
enum Charge {
    /// The same for any count that the tier holds.
    Flat,
    /// For each series alone.
    Series(String),
    /// Its flat amount when a count reaches it, and more for each series.
    FlatAndSeries(String),
}

impl Charge {
    fn new(mode: TiersMode, tier: &SeriesTier) -> Self {
        let amount = |amount: Option<Cents>| amount.filter(|amount| !amount.is_zero());
        let Some(unit_amount) = amount(tier.unit_amount) else {
            return Self::Flat;
        };
        let unit_amount = rate(unit_amount);
        if amount(tier.flat_amount).is_some() {
            return Self::FlatAndSeries(format!("each further series costs {unit_amount}"));
        }
        Self::Series(match mode {
            TiersMode::Volume => format!("every series costs {unit_amount}"),
            TiersMode::Graduated => format!("each further series costs {unit_amount}"),
        })
    }
}

/// Whole cents in dollars, with the cents only when there are some.
fn dollars(cents: u64) -> String {
    if cents.is_multiple_of(100) {
        format!("${}", count(cents.div_euclid(100)))
    } else {
        dollars_and_cents(cents)
    }
}

fn dollars_and_cents(cents: u64) -> String {
    format!(
        "${}.{:02}",
        count(cents.div_euclid(100)),
        cents.rem_euclid(100)
    )
}

/// An amount in dollars, with every place that Stripe charges, and the cents only when there are
/// some.
fn rate(amount: Cents) -> String {
    let amount = amount.to_string();
    let (cents, fraction) = amount.split_once('.').unwrap_or((&amount, ""));
    let cents = format!("{cents:0>3}");
    let (dollars, cents) = cents.split_at(cents.len() - 2);
    if cents == "00" && fraction.is_empty() {
        format!("${dollars}")
    } else {
        format!("${dollars}.{cents}{fraction}")
    }
}

/// A whole number with its thousands apart: `1,250`.
fn count(number: impl Into<u64>) -> String {
    let digits = number.into().to_string();
    let first = digits.len() % 3;
    digits
        .char_indices()
        .fold(String::new(), |mut count, (index, digit)| {
            if index > 0 && index % 3 == first {
                count.push(',');
            }
            count.push(digit);
            count
        })
}

#[cfg(test)]
mod tests {
    use bencher_billing::{SeriesPrice, SeriesTier};
    use bencher_json::{BENCHER_CALENDLY_URL, PlanLevel, organization::plan::TiersMode};
    use chrono::NaiveDate;
    use pretty_assertions::assert_eq;

    use super::{FmtBody as _, UsageAlertBody, UsageAlertFacts, escape};
    use crate::model::organization::usage_alert::{Mark, Recorded, Usage};

    const CONSOLE: &str = "https://bencher.example";
    const TOKEN: &str = "aaaa.bbbb.cccc";

    // Each email of a Pro plan, word for word, in both parts, with every link absolute.
    #[test]
    fn pro_says_each_alert() {
        let pro = pro();
        for (usage, recorded, subject, paragraph) in [
            (
                series(&pro, 203),
                None,
                "Acme is at 203 of 250 Benchmark Series",
                "Acme has 203 active Benchmark Series in the billing period Dec 3 to Jan 3. Up to 250, the Benchmark Series price is $100. Above 250, it is $150 for the period.",
            ),
            (
                series(&pro, 410),
                Some(375),
                "Acme is at 410 of 500 Benchmark Series",
                "Acme has 410 active Benchmark Series in the billing period Dec 3 to Jan 3. Up to 500, the Benchmark Series price is $200. Above 500, every series costs $0.40.",
            ),
            (
                series(&pro, 256),
                Some(200),
                "Acme has passed 250 Benchmark Series",
                "Acme has 256 active Benchmark Series in the billing period Dec 3 to Jan 3. The Benchmark Series price for the period is now $150, up from $100. The next tier starts above 375.",
            ),
            (
                series(&pro, 512),
                Some(400),
                "Acme has passed 500 Benchmark Series",
                "Acme has 512 active Benchmark Series in the billing period Dec 3 to Jan 3. Above 500, every series costs $0.40, so the Benchmark Series price for the period is now $204.80. Get in touch about an Enterprise plan.",
            ),
            (
                bare_metal(8_000),
                None,
                "Acme has used $80 of $100 of bare metal",
                "Acme has used $80.00 of bare metal in the billing period Dec 3 to Jan 3. This alert is set at $100.",
            ),
            (
                bare_metal(10_001),
                Some(8_000),
                "Acme has used $100 of bare metal",
                "Acme has used $100.01 of bare metal in the billing period Dec 3 to Jan 3.",
            ),
        ] {
            let body = body(facts(PlanLevel::Pro, usage, recorded));
            let offers = paragraph.contains("Get in touch");
            let booking = if offers {
                format!("Get in touch: {BENCHER_CALENDLY_URL}\n")
            } else {
                String::new()
            };
            assert_eq!(
                body.text(),
                format!(
                    "{subject}

{paragraph}

Billing: {CONSOLE}/console/organizations/acme/billing
{booking}Unsubscribe from usage alerts: {CONSOLE}/auth/unsubscribe#token={TOKEN}
"
                )
            );
            let template = body.template();
            for expected in [
                format!("<title>{subject}</title>"),
                format!("<h1 class=\"title\">{subject}</h1>"),
                format!(
                    "<p>{}</p>",
                    paragraph.replace("Get in touch", &booking_link())
                ),
                format!("href=\"{CONSOLE}/console/organizations/acme/billing\""),
                format!(
                    "<a href=\"{CONSOLE}/auth/unsubscribe#token={TOKEN}\">Unsubscribe from usage alerts</a>"
                ),
            ] {
                assert!(template.contains(&expected), "{expected}\n{template}");
            }
        }
    }

    // Kills: an offer with no link, or with one in only 1 part, and a link in an email without the
    // offer.
    #[test]
    fn get_in_touch_opens_the_booking_page() {
        let pro = pro();
        for (level, active_series, trial, cancel_at_period_end, offers) in [
            (PlanLevel::Pro, 512, false, false, true),
            (PlanLevel::Pro, 512, false, true, true),
            (PlanLevel::Pro, 512, true, false, true),
            (PlanLevel::Pro, 512, true, true, false),
            (PlanLevel::Pro, 256, false, false, false),
            (PlanLevel::Enterprise, 512, false, false, false),
        ] {
            let body = body(UsageAlertFacts {
                trial,
                cancel_at_period_end,
                ..facts(level, series(&pro, active_series), None)
            });
            let text = body.text();
            let template = body.template();
            if offers {
                let lines = format!("/billing\nGet in touch: {BENCHER_CALENDLY_URL}\nUnsubscribe");
                assert!(text.contains(&lines), "{text}");
                let offer = format!(" {} about an Enterprise plan.</p>", booking_link());
                assert!(template.contains(&offer), "{template}");
            } else {
                for part in [text, template] {
                    assert!(!part.contains("Get in touch"), "{part}");
                    assert!(!part.contains(BENCHER_CALENDLY_URL), "{part}");
                }
            }
        }
    }

    // Kills: a price that reads as charged in the trial, a price after a trial that ends the plan,
    // and a paid plan set to cancel that loses the price it still charges.
    #[test]
    fn a_trial_gives_the_price_after_it() {
        let pro = pro();
        for (usage, recorded, trial, canceled) in [
            (
                series(&pro, 203),
                None,
                "After the trial, the Benchmark Series price is $100 up to 250. Above 250, it is $150 for the period.",
                "Up to 250, the Benchmark Series price is $100. Above 250, it is $150 for the period.",
            ),
            (
                series(&pro, 256),
                Some(200),
                "After the trial, the Benchmark Series price is $150 at 256. The next tier starts above 375.",
                "The Benchmark Series price for the period is now $150, up from $100. The next tier starts above 375.",
            ),
            (
                series(&pro, 512),
                Some(400),
                "Above 500, every series costs $0.40, so after the trial the Benchmark Series price is $204.80 at 512. Get in touch about an Enterprise plan.",
                "Above 500, every series costs $0.40, so the Benchmark Series price for the period is now $204.80. Get in touch about an Enterprise plan.",
            ),
        ] {
            let facts = |trial, cancel_at_period_end| UsageAlertFacts {
                trial,
                cancel_at_period_end,
                ..facts(PlanLevel::Pro, usage, recorded)
            };
            assert_eq!(
                after_usage(&facts(true, false)),
                format!("Nothing is charged for the trial. {trial}")
            );
            assert_eq!(
                after_usage(&facts(true, true)),
                "Nothing is charged for the trial."
            );
            assert_eq!(after_usage(&facts(false, true)), canceled);
        }
        for cancel_at_period_end in [false, true] {
            let facts = |used, recorded| UsageAlertFacts {
                trial: true,
                cancel_at_period_end,
                ..facts(PlanLevel::Pro, bare_metal(used), recorded)
            };
            assert_eq!(
                after_usage(&facts(8_000, None)),
                "Nothing is charged for the trial. This alert is set at $100."
            );
            assert_eq!(
                after_usage(&facts(10_000, Some(8_000))),
                "Nothing is charged for the trial."
            );
        }
    }

    // Kills: "up to" for a price that moves with each series, "every series" for a tier that prices
    // only the series in it, a flat amount left out of the price that a tier starts at, and a price
    // that Pro alone has.
    #[test]
    fn a_deal_says_its_own_prices() {
        let by_series = volume(&[
            tier(Some(1_000), None, Some("50")),
            tier(None, None, Some("40")),
        ]);
        let graduated = SeriesPrice {
            mode: TiersMode::Graduated,
            tiers: vec![
                tier(Some(1_000), Some("250000"), None),
                tier(None, Some("0"), Some("12.5")),
            ],
        };
        let both = volume(&[
            tier(Some(100), Some("5000"), Some("0")),
            tier(Some(1_000), Some("2000"), Some("40")),
            tier(None, Some("0"), Some("30")),
        ]);
        for (price, active_series, recorded, expected) in [
            (
                &by_series,
                803,
                None,
                "At 803, the Benchmark Series price is $401.50. Above 1,000, every series costs $0.40.",
            ),
            (
                &by_series,
                1_200,
                Some(800),
                "Above 1,000, every series costs $0.40, so the Benchmark Series price for the period is now $480.",
            ),
            (
                &graduated,
                803,
                None,
                "Up to 1,000, the Benchmark Series price is $2,500. Above 1,000, each further series costs $0.125.",
            ),
            (
                &graduated,
                1_200,
                Some(800),
                "Above 1,000, each further series costs $0.125, so the Benchmark Series price for the period is now $2,525.",
            ),
            (
                &both,
                80,
                None,
                "Up to 100, the Benchmark Series price is $50. Above 100, it starts at $60.40, and each further series costs $0.40.",
            ),
            (
                &both,
                101,
                Some(80),
                "The Benchmark Series price for the period is now $60.40, up from $50. Above 100, each further series costs $0.40. The next tier starts above 1,000.",
            ),
        ] {
            let facts = facts(
                PlanLevel::Enterprise,
                series(price, active_series),
                recorded,
            );
            assert_eq!(after_usage(&facts), expected);
        }
    }

    // Kills: "up from" a price that was higher or the same.
    #[test]
    fn a_price_that_does_not_rise_is_not_up_from_the_one_before() {
        for (above, price) in [("9000", "$90"), ("10000", "$100")] {
            let deal = volume(&[
                tier(Some(250), Some("10000"), None),
                tier(None, Some(above), None),
            ]);
            assert_eq!(
                after_usage(&facts(PlanLevel::Enterprise, series(&deal, 251), Some(200))),
                format!("The Benchmark Series price for the period is now {price}.")
            );
        }
    }

    // Kills: a period of a year whose 2 dates read the same, and one that starts a leap day short.
    #[test]
    fn a_period_of_a_year_shows_its_years() {
        for (start, end, expected) in [
            ((2026, 12, 3), (2027, 11, 3), "Dec 3 to Nov 3"),
            ((2026, 12, 3), (2027, 12, 3), "Dec 3, 2026 to Dec 3, 2027"),
            ((2028, 2, 29), (2029, 2, 28), "Feb 29, 2028 to Feb 28, 2029"),
        ] {
            let mut body = body(facts(PlanLevel::Pro, bare_metal(10_000), None));
            body.period = [date(start), date(end)];
            assert_eq!(
                body.paragraph(),
                format!("Acme has used $100.00 of bare metal in the billing period {expected}.")
            );
        }
    }

    // Kills: a bound that reads as passed at the bound itself.
    #[test]
    fn a_count_equal_to_its_bound_has_not_passed_it() {
        let body = body(facts(PlanLevel::Pro, series(&pro(), 250), None));
        assert_eq!(body.subject(), "Acme is at 250 of 250 Benchmark Series");
        assert_eq!(
            body.paragraph(),
            "Acme has 250 active Benchmark Series in the billing period Dec 3 to Jan 3. Up to 250, the Benchmark Series price is $100. Above 250, it is $150 for the period."
        );
    }

    // Kills: a next tier after the last one, for a price with no open tier.
    #[test]
    fn a_last_tier_with_a_bound_has_no_next_tier() {
        let deal = volume(&[
            tier(Some(250), Some("10000"), None),
            tier(Some(500), Some("20000"), None),
        ]);
        for (active_series, recorded, expected) in [
            (
                256,
                Some(200),
                "The Benchmark Series price for the period is now $200, up from $100.",
            ),
            (
                410,
                Some(250),
                "Up to 500, the Benchmark Series price is $200.",
            ),
        ] {
            let facts = facts(
                PlanLevel::Enterprise,
                series(&deal, active_series),
                recorded,
            );
            assert_eq!(after_usage(&facts), expected);
        }
    }

    // A name a person chooses reaches the HTML part as text, in every place it appears, and the
    // text part as it is.
    #[test]
    fn html_escapes_the_name() {
        const CHOSEN: &str = "<b>&\"x";
        let body = named(CHOSEN, facts(PlanLevel::Pro, bare_metal(10_000), None));
        let template = body.template();
        assert!(!template.contains(CHOSEN), "{template}");
        // The title, the heading, and the paragraph.
        assert_eq!(template.matches(&escape(CHOSEN)).count(), 3, "{template}");
        assert_eq!(body.text().matches(CHOSEN).count(), 2);
    }

    #[test]
    fn debug_leaves_out_the_figures_and_the_token() {
        let debug = format!(
            "{:?}",
            body(facts(PlanLevel::Pro, bare_metal(12_345), None))
        );
        for secret in ["12345", "123.45", TOKEN] {
            assert!(!debug.contains(secret), "{debug}");
        }
    }

    fn booking_link() -> String {
        format!("<a href=\"{BENCHER_CALENDLY_URL}\">Get in touch</a>")
    }

    /// The paragraph past its first sentence, which gives the usage.
    fn after_usage(facts: &UsageAlertFacts) -> String {
        let paragraph = body(facts.clone()).paragraph();
        let (_, after) = paragraph.split_once(". ").unwrap();
        after.to_owned()
    }

    fn body(facts: UsageAlertFacts) -> UsageAlertBody {
        named("Acme", facts)
    }

    fn named(name: &str, facts: UsageAlertFacts) -> UsageAlertBody {
        UsageAlertBody::new(
            &CONSOLE.parse().unwrap(),
            &name.parse().unwrap(),
            &"acme".parse().unwrap(),
            [date((2026, 12, 3)), date((2027, 1, 3))],
            facts,
            &TOKEN.parse().unwrap(),
        )
    }

    fn date((year, month, day): (i32, u32, u32)) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    /// What the alert of `usage` states, when `recorded` is the highest mark before it.
    fn facts(level: PlanLevel, usage: Usage<'_>, recorded: Option<u32>) -> UsageAlertFacts {
        let recorded = Recorded {
            highest: recorded.map(Mark::from),
            alerts: 0,
        };
        let (_, usage) = usage.step(recorded).unwrap();
        UsageAlertFacts {
            level,
            trial: false,
            cancel_at_period_end: false,
            usage,
        }
    }

    fn series(price: &SeriesPrice, active_series: u32) -> Usage<'_> {
        Usage::Series {
            active_series,
            price,
        }
    }

    fn bare_metal(used: u64) -> Usage<'static> {
        Usage::BareMetal {
            used,
            amount: 10_000,
        }
    }

    fn pro() -> SeriesPrice {
        volume(&[
            tier(Some(250), Some("10000"), None),
            tier(Some(375), Some("15000"), None),
            tier(Some(500), Some("20000"), None),
            tier(None, None, Some("40")),
        ])
    }

    fn volume(tiers: &[SeriesTier]) -> SeriesPrice {
        SeriesPrice {
            mode: TiersMode::Volume,
            tiers: tiers.to_vec(),
        }
    }

    fn tier(up_to: Option<u32>, flat: Option<&str>, unit: Option<&str>) -> SeriesTier {
        let cents = |amount: &str| amount.parse().unwrap();
        SeriesTier {
            up_to,
            unit_amount: unit.map(cents),
            flat_amount: flat.map(cents),
        }
    }
}
