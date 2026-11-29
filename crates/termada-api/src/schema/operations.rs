// Adapted from Herdr's `src/api/schema/operations.rs` (Copyright Herdr contributors,
// Apache-2.0; see NOTICE). Changes: tests removed, module paths set for this crate, and each
// method reduced to its wire name.

macro_rules! define_operations {
    ($( $variant:ident($params:ty) => $name:literal; )*) => {
        #[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
        #[serde(tag = "method", content = "params")]
        // Request enums are short-lived wire values; keeping variants direct preserves
        // the simple serde shape and avoids boxing churn across every caller.
        #[allow(clippy::large_enum_variant)]
        pub enum Method {
            $(#[serde(rename = $name)] $variant($params),)*
        }

        impl Method {
            /// Every method's wire name, in wire order.
            pub const NAMES: &'static [&'static str] = &[$($name,)*];

            /// The method's wire name.
            pub fn name(&self) -> &'static str {
                match self {
                    $(Self::$variant(_) => $name,)*
                }
            }
        }
    };
}

pub(super) use define_operations;
