#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

const DEFAULT_PER_PAGE: u8 = 8;

// TODO allow flattened, nested query params once possible
// https://github.com/oxidecomputer/dropshot/issues/721#issuecomment-1641027867
#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonPagination<S> {
    /// The field to sort by.
    /// If not specified, the default sort field is used.
    pub sort: Option<S>,
    /// The direction to sort by.
    /// If not specified, the default sort direction is used.
    pub direction: Option<JsonDirection>,
    /// The number of items to return per page.
    /// If not specified, the default number of items per page (8) is used.
    pub per_page: Option<u8>,
    /// The page number to return.
    /// If not specified, the first page is returned.
    pub page: Option<u32>,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum JsonDirection {
    Asc,
    Desc,
}

impl<S> JsonPagination<S> {
    pub fn order(&self) -> S
    where
        S: Clone + Copy + Default,
    {
        self.sort.unwrap_or_default()
    }

    pub fn offset(&self) -> i64 {
        match self.page {
            Some(page @ 2u32..=u32::MAX) => i64::from(page - 1) * i64::from(self.per_page()),
            Some(0 | 1) | None => 0,
        }
    }

    pub fn limit(&self) -> i64 {
        i64::from(self.per_page())
    }

    fn per_page(&self) -> u8 {
        self.per_page.unwrap_or(DEFAULT_PER_PAGE)
    }
}

#[cfg(test)]
mod tests {
    use hegel::{TestCase, generators as gs};
    use pretty_assertions::assert_eq;

    use super::JsonPagination;

    /// The rows of `list` that `page` selects, as a list query does with its offset and limit.
    fn select(list: &[usize], per_page: Option<u8>, page: Option<u32>) -> Vec<usize> {
        let pagination = JsonPagination::<()> {
            sort: None,
            direction: None,
            per_page,
            page,
        };
        list.iter()
            .skip(usize::try_from(pagination.offset()).unwrap())
            .take(usize::try_from(pagination.limit()).unwrap())
            .copied()
            .collect()
    }

    // Pages from the first on hold the list in order, each row once, every page full but the
    // last, at 8 rows a page unless asked otherwise; no page, or page 0, is the first page.
    #[hegel::test]
    #[hegel::explicit_test_case(per_page = None::<u8>, len = 17_usize)]
    #[hegel::explicit_test_case(per_page = Some(1_u8), len = 3_usize)]
    #[hegel::explicit_test_case(per_page = Some(u8::MAX), len = 511_usize)]
    fn property_pages_hold_the_list_once_in_order(tc: TestCase) {
        let per_page = tc.draw(gs::optional(gs::integers::<u8>().min_value(1)));
        let len = tc.draw(gs::integers::<usize>().max_value(600));
        let list = (0..len).collect::<Vec<_>>();
        let size = usize::from(per_page.unwrap_or(8));

        let mut listed = Vec::new();
        let mut pages = 0;
        for page in 1.. {
            let rows = select(&list, per_page, Some(page));
            if rows.is_empty() {
                break;
            }
            pages += 1;
            assert!(rows.len() == size || listed.len() + rows.len() == len);
            listed.extend(rows);
            assert!(listed.len() <= len, "page {page} goes past the list");
        }
        assert_eq!(listed, list);
        assert_eq!(pages, len.div_ceil(size));
        assert_eq!(
            select(&list, per_page, None),
            select(&list, per_page, Some(1))
        );
        assert_eq!(
            select(&list, per_page, Some(0)),
            select(&list, per_page, Some(1))
        );
    }

    // The last two pages have offsets past `u32::MAX`; the first of them is `1 << 32`.
    #[test]
    fn a_page_past_the_end_is_empty() {
        let list = (0..600).collect::<Vec<_>>();
        assert_eq!(select(&list, Some(2), Some(300)), [598, 599]);
        for page in [301, (1 << 31) + 1, u32::MAX] {
            assert_eq!(
                select(&list, Some(2), Some(page)),
                Vec::<usize>::new(),
                "{page}"
            );
        }
    }

    // A page of no rows selects nothing, whatever page it is.
    #[hegel::test]
    fn property_zero_per_page_selects_nothing(tc: TestCase) {
        let page = tc.draw(gs::optional(gs::integers::<u32>()));
        assert_eq!(select(&[0, 1, 2], Some(0), page), Vec::<usize>::new());
    }
}
