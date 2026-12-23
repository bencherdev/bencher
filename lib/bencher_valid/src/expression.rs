use std::{iter::Peekable, str::FromStr};

use serde::{Deserialize, Serialize, Serializer};
#[cfg(feature = "wasm")]
use wasm_bindgen::prelude::{JsError, wasm_bindgen};

use crate::{ValidError, VariableName};

/// The calculation of a formula over its variables, such as `1e9 * input_bytes / latency`.
///
/// ```text
/// expression = product (("+" | "-") product)*
/// product    = factor (("*" | "/") factor)*
/// factor     = "-" factor | number | name | "(" expression ")"
/// number     = digits ("." digits)? ("e" ("+" | "-")? digits)?
/// name       = [a-z_][a-z0-9_]*
/// ```
///
/// A name followed by `(` and a `,` are reserved for functions, so both are errors.
#[derive(Debug, Clone, Deserialize)]
#[serde(try_from = "String")]
pub struct Expression {
    text: String,
    root: Node,
    variables: Vec<VariableName>,
}

impl Expression {
    /// The most characters in an expression.
    pub const MAX_LEN: usize = 256;
    /// The most distinct variables in an expression.
    pub const MAX_VARIABLES: usize = 8;

    fn parse(text: String) -> Result<Self, ExpressionError> {
        // The length bounds how deep the parser can recurse.
        let len = text.chars().count();
        if len > Self::MAX_LEN {
            return Err(ExpressionError::Length(len));
        }
        let mut parser = Parser {
            tokens: Tokens(&text).peekable(),
            variables: Vec::new(),
        };
        let root = parser.sum()?;
        if let Some(token) = parser.tokens.next() {
            return Err(ExpressionError::unexpected(Some(token)));
        }
        let variables = parser.variables;
        if variables.len() > Self::MAX_VARIABLES {
            return Err(ExpressionError::Variables(variables.len()));
        }
        Ok(Self {
            text,
            root,
            variables,
        })
    }

    /// The variables, each once, in the order they are first used.
    pub fn variables(&self) -> &[VariableName] {
        &self.variables
    }

    /// The variable that is the whole expression, in any number of parentheses.
    pub fn identity(&self) -> Option<&VariableName> {
        if let Node::Variable(name) = &self.root {
            Some(name)
        } else {
            None
        }
    }

    /// The value of the expression, given the value of each variable.
    ///
    /// There is none when a variable has none, or as soon as any step is not finite:
    /// `1 / (1 / 0)` has no value, and it is not 0.
    pub fn evaluate<F>(&self, value: F) -> Option<f64>
    where
        F: Fn(&VariableName) -> Option<f64>,
    {
        self.root.evaluate(&value)
    }
}

/// 2 expressions are equal when they calculate the same, whatever their spaces and parentheses.
impl PartialEq for Expression {
    fn eq(&self, other: &Self) -> bool {
        self.root == other.root
    }
}

impl TryFrom<String> for Expression {
    type Error = ValidError;

    fn try_from(expression: String) -> Result<Self, Self::Error> {
        Self::parse(expression).map_err(ValidError::Expression)
    }
}

impl FromStr for Expression {
    type Err = ValidError;

    fn from_str(expression: &str) -> Result<Self, Self::Err> {
        Self::try_from(expression.to_owned())
    }
}

impl From<Expression> for String {
    fn from(expression: Expression) -> Self {
        expression.text
    }
}

impl Serialize for Expression {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.text)
    }
}

#[cfg(feature = "schema")]
impl schemars::JsonSchema for Expression {
    fn schema_name() -> String {
        "Expression".to_owned()
    }

    fn json_schema(_generator: &mut schemars::r#gen::SchemaGenerator) -> schemars::schema::Schema {
        use schemars::schema::{InstanceType, SchemaObject, StringValidation};

        SchemaObject {
            instance_type: Some(InstanceType::String.into()),
            string: Some(Box::new(StringValidation {
                max_length: u32::try_from(Self::MAX_LEN).ok(),
                ..Default::default()
            })),
            ..Default::default()
        }
        .into()
    }
}

/// What is wrong with an expression, in a few words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ExpressionError {
    #[error("{0} of {max}", max = Expression::MAX_LEN)]
    Length(usize),
    #[error("unexpected end")]
    UnexpectedEnd,
    #[error("unexpected {0}")]
    Unexpected(String),
    #[error("{0} is not finite")]
    NotFinite(String),
    #[error("{0} is not a function")]
    NotFunction(String),
    #[error("variable {0} of {max}", max = VariableName::MAX_LEN)]
    VariableLength(usize),
    #[error("{0} of {max} variables", max = Expression::MAX_VARIABLES)]
    Variables(usize),
}

impl ExpressionError {
    fn unexpected(token: Option<Token<'_>>) -> Self {
        match token {
            Some(Token::Number(text) | Token::Word(text)) => Self::Unexpected(shorten(text)),
            Some(Token::Symbol(symbol)) => Self::Unexpected(symbol.into()),
            None => Self::UnexpectedEnd,
        }
    }
}

/// The variables of `expression`, or a thrown `Error` whose message is what is wrong with it.
#[cfg(feature = "wasm")]
#[wasm_bindgen]
pub fn expression_variables(expression: &str) -> Result<Vec<String>, JsError> {
    let Expression { variables, .. } = Expression::parse(expression.to_owned())?;
    Ok(variables.into_iter().map(Into::into).collect())
}

#[derive(Debug, Clone, PartialEq)]
enum Node {
    Number(f64),
    Variable(VariableName),
    Negate(Box<Self>),
    Binary {
        operator: Operator,
        left: Box<Self>,
        right: Box<Self>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operator {
    Add,
    Subtract,
    Multiply,
    Divide,
}

impl Node {
    fn evaluate<F>(&self, value: &F) -> Option<f64>
    where
        F: Fn(&VariableName) -> Option<f64>,
    {
        let result = match self {
            Self::Number(number) => *number,
            Self::Variable(name) => value(name)?,
            Self::Negate(node) => -node.evaluate(value)?,
            Self::Binary {
                operator,
                left,
                right,
            } => {
                let left = left.evaluate(value)?;
                let right = right.evaluate(value)?;
                match operator {
                    Operator::Add => left + right,
                    Operator::Subtract => left - right,
                    Operator::Multiply => left * right,
                    Operator::Divide => left / right,
                }
            },
        };
        result.is_finite().then_some(result)
    }
}

struct Parser<'a> {
    tokens: Peekable<Tokens<'a>>,
    variables: Vec<VariableName>,
}

impl Parser<'_> {
    fn sum(&mut self) -> Result<Node, ExpressionError> {
        self.chain(
            [('+', Operator::Add), ('-', Operator::Subtract)],
            Self::product,
        )
    }

    fn product(&mut self) -> Result<Node, ExpressionError> {
        self.chain(
            [('*', Operator::Multiply), ('/', Operator::Divide)],
            Self::factor,
        )
    }

    fn chain(
        &mut self,
        operators: [(char, Operator); 2],
        operand: fn(&mut Self) -> Result<Node, ExpressionError>,
    ) -> Result<Node, ExpressionError> {
        let mut left = operand(self)?;
        while let Some(operator) = operators
            .into_iter()
            .find_map(|(symbol, operator)| self.take(symbol).then_some(operator))
        {
            left = Node::Binary {
                operator,
                left: Box::new(left),
                right: Box::new(operand(self)?),
            };
        }
        Ok(left)
    }

    fn factor(&mut self) -> Result<Node, ExpressionError> {
        if self.take('-') {
            return self.factor().map(Box::new).map(Node::Negate);
        }
        if self.take('(') {
            let inner = self.sum()?;
            return if self.take(')') {
                Ok(inner)
            } else {
                Err(ExpressionError::unexpected(self.tokens.next()))
            };
        }
        let token = self.tokens.next();
        if let Some(Token::Number(number)) = token {
            return number
                .parse::<f64>()
                .ok()
                .filter(|number| number.is_finite())
                .map(Node::Number)
                .ok_or_else(|| ExpressionError::NotFinite(shorten(number)));
        }
        if let Some(Token::Word(word)) = token
            && VariableName::is_spelling(word)
        {
            return self.variable(word).map(Node::Variable);
        }
        Err(ExpressionError::unexpected(token))
    }

    fn variable(&mut self, word: &str) -> Result<VariableName, ExpressionError> {
        if self.take('(') {
            return Err(ExpressionError::NotFunction(shorten(word)));
        }
        let name = word
            .parse::<VariableName>()
            .map_err(|_too_long| ExpressionError::VariableLength(word.len()))?;
        if !self.variables.contains(&name) {
            self.variables.push(name.clone());
        }
        Ok(name)
    }

    fn take(&mut self, symbol: char) -> bool {
        self.tokens.next_if_eq(&Token::Symbol(symbol)).is_some()
    }
}

/// A word in an error, cut so that the error stays short.
fn shorten(word: &str) -> String {
    if let Some((end, _)) = word.char_indices().nth(VariableName::MAX_LEN) {
        let (start, _) = word.split_at(end);
        format!("{start}\u{2026}")
    } else {
        word.to_owned()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Token<'a> {
    Number(&'a str),
    /// A run of letters, digits, and `_`, whatever its case, so `Latency` is one unexpected
    /// word and never the name `atency`.
    Word(&'a str),
    Symbol(char),
}

struct Tokens<'a>(&'a str);

impl<'a> Iterator for Tokens<'a> {
    type Item = Token<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let text = self.0.trim_start();
        if let Some(rest) = after_number(text) {
            self.0 = rest;
            return Some(Token::Number(before(text, rest)));
        }
        if let Some(rest) = after(text, |c| c.is_alphanumeric() || c == '_') {
            self.0 = rest;
            return Some(Token::Word(before(text, rest)));
        }
        let mut chars = text.chars();
        let symbol = chars.next()?;
        self.0 = chars.as_str();
        Some(Token::Symbol(symbol))
    }
}

/// What follows the number that `text` starts with, if it starts with one.
fn after_number(text: &str) -> Option<&str> {
    let after_digits = |text| after(text, |c| c.is_ascii_digit());
    let whole = after_digits(text)?;
    let fraction = whole
        .strip_prefix('.')
        .and_then(after_digits)
        .unwrap_or(whole);
    let exponent = fraction
        .strip_prefix('e')
        .map(|exponent| exponent.strip_prefix(['+', '-']).unwrap_or(exponent))
        .and_then(after_digits)
        .unwrap_or(fraction);
    Some(exponent)
}

/// What follows the run of `kind` that `text` starts with, if it starts with one.
fn after(text: &str, kind: fn(char) -> bool) -> Option<&str> {
    let rest = text.trim_start_matches(kind);
    (rest.len() < text.len()).then_some(rest)
}

/// What comes before `rest` at the end of `text`.
fn before<'a>(text: &'a str, rest: &str) -> &'a str {
    text.strip_suffix(rest).unwrap_or(text)
}

#[cfg(test)]
mod tests {
    use hegel::{Generator as _, TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::{Expression, Node, Operator};

    fn parse(expression: &str) -> Expression {
        Expression::parse(expression.to_owned())
            .unwrap_or_else(|error| panic!("{expression}: {error}"))
    }

    fn fault(expression: &str) -> String {
        Expression::parse(expression.to_owned())
            .map(|_| ())
            .expect_err(expression)
            .to_string()
    }

    /// The value of an expression of `a` = 8, `b` = 4, `c` = 2, and `n`, which has none.
    fn evaluate(expression: &str) -> Option<f64> {
        parse(expression).evaluate(|name| match name.as_ref() {
            "a" => Some(8.0),
            "b" => Some(4.0),
            "c" => Some(2.0),
            _ => None,
        })
    }

    #[test]
    fn precedence_and_associativity() {
        for (expression, value) in [
            ("a + b * c", 16.0),
            ("a * b + c", 34.0),
            ("(a + b) * c", 24.0),
            ("a - b - c", 2.0),
            ("a - (b - c)", 6.0),
            ("a / b / c", 1.0),
            ("a / (b / c)", 4.0),
            ("a / b * c", 4.0),
            ("-a + b", -4.0),
            ("-(a + b)", -12.0),
            ("a - -b", 12.0),
            ("a / -b", -2.0),
            ("--a", 8.0),
            ("\ta\n*\u{a0}b ", 32.0),
        ] {
            assert_eq!(evaluate(expression), Some(value), "{expression}");
        }
    }

    #[test]
    fn number_spellings() {
        for (expression, value) in [
            ("007", 7.0),
            ("0.5", 0.5),
            ("1e9", 1_000_000_000.0),
            ("2.5e+3", 2500.0),
            ("25e-1", 2.5),
            ("1e-999", 0.0),
        ] {
            assert_eq!(evaluate(expression), Some(value), "{expression}");
        }
    }

    // A step that is not finite can lead to a result that is, so the last one is not enough.
    #[test]
    fn a_step_that_is_not_finite_has_no_value() {
        for expression in [
            "a / 0",
            "0 / 0",
            "1 / (1 / 0)",
            "1 / (1e308 * 10)",
            "0 * -(1e308 + 1e308)",
            "n",
            "0 * n",
        ] {
            assert_eq!(evaluate(expression), None, "{expression}");
        }
        for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert_eq!(parse("1 / x").evaluate(|_| Some(value)), None, "{value}");
        }
    }

    #[test]
    fn faults_name_what_is_wrong() {
        for (expression, error) in [
            ("", "unexpected end"),
            (" ", "unexpected end"),
            ("1e9 *", "unexpected end"),
            ("(a", "unexpected end"),
            ("a)", "unexpected )"),
            ("()", "unexpected )"),
            ("(a b)", "unexpected b"),
            ("a 12", "unexpected 12"),
            ("+a", "unexpected +"),
            ("a ^ 2", "unexpected ^"),
            // No implicit multiplication.
            ("2e", "unexpected e"),
            ("2n", "unexpected n"),
            ("2e+", "unexpected e"),
            ("2(a)", "unexpected ("),
            // Only the one spelling of a number.
            (".5", "unexpected ."),
            ("1.", "unexpected ."),
            ("1E9", "unexpected E9"),
            ("1_000", "unexpected _000"),
            ("\u{663}", "unexpected \u{663}"),
            // One word, never a name inside it.
            ("Latency", "unexpected Latency"),
            ("inputBytes", "unexpected inputBytes"),
            ("d\u{e9}bit", "unexpected d\u{e9}bit"),
            ("a\u{1f600}", "unexpected \u{1f600}"),
            // Reserved for functions.
            ("log(a)", "log is not a function"),
            ("log2 (a)", "log2 is not a function"),
            ("a, b", "unexpected ,"),
            ("1e999", "1e999 is not finite"),
        ] {
            assert_eq!(fault(expression), error, "{expression}");
        }
    }

    #[test]
    fn faults_stay_short() {
        let long = "a".repeat(33);
        let short = format!("{}\u{2026}", "a".repeat(32));
        for (expression, error) in [
            (format!("{long}(1)"), format!("{short} is not a function")),
            (format!("1 {long}"), format!("unexpected {short}")),
            (
                "\u{e9}".repeat(33),
                format!("unexpected {}\u{2026}", "\u{e9}".repeat(32)),
            ),
            (
                format!("1e{}999", "0".repeat(30)),
                format!("1e{}\u{2026} is not finite", "0".repeat(30)),
            ),
        ] {
            assert_eq!(fault(&expression), error, "{expression}");
        }
    }

    #[test]
    fn limits() {
        let nested = format!("{}aa{}", "(".repeat(127), ")".repeat(127));
        assert_eq!(nested.len(), Expression::MAX_LEN);
        parse(&nested);
        assert_eq!(fault(&"a".repeat(257)), "257 of 256");
        assert_eq!(fault(&"(".repeat(256)), "unexpected end");
        // Characters count, not bytes.
        assert_eq!(fault(&"\u{e9}".repeat(312)), "312 of 256");
        assert_eq!(
            fault(&format!("{}+", "\u{3000}".repeat(255))),
            "unexpected +"
        );

        parse(&"a".repeat(32));
        assert_eq!(fault(&"a".repeat(33)), "variable 33 of 32");

        parse("a + b + c + d + e + f + g + h + a");
        assert_eq!(
            fault("a + b + c + d + e + f + g + h + i"),
            "9 of 8 variables"
        );
        assert_eq!(
            fault("a + b + c + d + e + f + g + h + i + j"),
            "10 of 8 variables"
        );
    }

    #[test]
    fn variables_are_listed_once_in_order_of_use() {
        let variables = |expression: &str| {
            parse(expression)
                .variables()
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
        };
        assert_eq!(variables("1e9 * n / (t - n)"), ["n", "t"]);
        assert_eq!(variables("1 + 2"), Vec::<String>::new());
    }

    #[test]
    fn an_identity_is_one_variable_in_any_parentheses() {
        for expression in ["latency", " ((latency)) "] {
            assert_eq!(
                parse(expression).identity().map(AsRef::as_ref),
                Some("latency"),
                "{expression}"
            );
        }
        for expression in ["1 * latency", "-latency", "--latency", "1", "a - b"] {
            assert_eq!(parse(expression).identity(), None, "{expression}");
        }
    }

    #[test]
    fn expressions_are_equal_by_what_they_calculate() {
        for same in ["1e9*n/t", " 1000000000 * n / t ", "((1e9 * (n)) / t)"] {
            assert_eq!(parse(same), parse("1e9 * n / t"), "{same}");
        }
        for other in ["1e9 * (n / t)", "1e9 * t / n", "1e8 * n / t", "1e9 * n / s"] {
            assert_ne!(parse(other), parse("1e9 * n / t"), "{other}");
        }
    }

    /// Pieces of expressions in any order, and any text at all.
    fn soup() -> impl gs::PrintableGenerator<String> {
        const PIECES: [&str; 16] = [
            "a", "n2", "1", "2.5", "1e9", "1e999", "e", ".", "+", "-", "*", "/", "(", ")", ",", " ",
        ];
        hegel::one_of!(
            gs::vecs(gs::sampled_from(PIECES.to_vec())).map(|pieces| pieces.concat()),
            gs::text(),
        )
    }

    #[hegel::test]
    fn property_any_text_parses_or_faults(tc: TestCase) {
        let text = tc.draw(soup());
        let json = serde_json::to_string(&text).unwrap();
        if let Ok(expression) = serde_json::from_str::<Expression>(&json) {
            assert_eq!(serde_json::to_string(&expression).unwrap(), json);
            for name in expression.variables() {
                assert!(text.contains(name.as_ref()), "{name} is in {text}");
            }
        }
    }

    const VARIABLES: [(&str, Option<f64>); 6] = [
        ("a", Some(3.0)),
        ("b", Some(-0.25)),
        ("zero", Some(0.0)),
        ("tiny", Some(5e-324)),
        ("huge", Some(f64::MAX)),
        ("none", None),
    ];

    /// An expression with the tree and the value it must have.
    #[derive(Debug, Clone)]
    struct Sample {
        text: String,
        /// How tightly the outermost operator binds: 0 for a sum, 1 for a product, and 2 for a factor.
        binding: u8,
        node: Node,
        value: Option<f64>,
    }

    impl Sample {
        /// The text as an operand where only `binding` or tighter reads back as one.
        fn operand(&self, binding: u8) -> String {
            if self.binding < binding {
                format!("({})", self.text)
            } else {
                self.text.clone()
            }
        }

        fn negate(self) -> Self {
            Self {
                text: format!("-{}", self.operand(2)),
                binding: 2,
                value: self.value.map(|value| -value),
                node: Node::Negate(Box::new(self.node)),
            }
        }

        fn binary(left: Self, symbol: char, right: Self) -> Self {
            let (binding, operator, apply): (_, _, fn(f64, f64) -> f64) = match symbol {
                '+' => (0, Operator::Add, |left, right| left + right),
                '-' => (0, Operator::Subtract, |left, right| left - right),
                '*' => (1, Operator::Multiply, |left, right| left * right),
                _ => (1, Operator::Divide, |left, right| left / right),
            };
            Self {
                text: format!(
                    "{} {symbol} {}",
                    left.operand(binding),
                    right.operand(binding + 1)
                ),
                binding,
                value: left
                    .value
                    .zip(right.value)
                    .map(|(left, right)| apply(left, right))
                    .filter(|value| value.is_finite()),
                node: Node::Binary {
                    operator,
                    left: Box::new(left.node),
                    right: Box::new(right.node),
                },
            }
        }
    }

    fn leaf() -> impl gs::PrintableGenerator<Sample> {
        hegel::one_of!(
            gs::floats::<f64>()
                .min_value(0.0)
                .allow_nan(false)
                .allow_infinity(false)
                .map(|number| Sample {
                    text: format!("{number:e}"),
                    binding: 2,
                    node: Node::Number(number),
                    value: Some(number),
                }),
            gs::sampled_from(VARIABLES.to_vec()).map(|(name, value)| Sample {
                text: name.to_owned(),
                binding: 2,
                node: Node::Variable(name.parse().unwrap()),
                value,
            }),
        )
    }

    fn sample() -> impl gs::PrintableGenerator<Sample> {
        gs::recursive(leaf(), |samples| {
            hegel::one_of!(
                samples.clone().map(Sample::negate),
                hegel::tuples!(
                    samples.clone(),
                    gs::sampled_from(vec!['+', '-', '*', '/']),
                    samples
                )
                .map(|(left, symbol, right)| Sample::binary(left, symbol, right)),
            )
        })
        .max_leaves(8)
    }

    // With only the parentheses it needs, a tree reads back as itself, and its value is what
    // the same steps give in Rust.
    #[hegel::test]
    fn property_a_printed_tree_reads_back_and_evaluates(tc: TestCase) {
        let Sample {
            text, node, value, ..
        } = tc.draw(sample());
        tc.assume(text.len() <= Expression::MAX_LEN);
        let expression = parse(&text);
        assert_eq!(expression.root, node, "{text}");
        let read = |name: &str| {
            VARIABLES
                .into_iter()
                .find_map(|(variable, value)| (variable == name).then_some(value))
                .unwrap()
        };
        assert_eq!(
            expression.evaluate(|name| read(name.as_ref())),
            value,
            "{text}"
        );
    }
}
