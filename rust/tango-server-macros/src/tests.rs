use super::*;

fn assert_rejected(args: Tokens, item: ItemImpl, message: &str) {
    let error = expand(args, item).expect_err("invalid annotation was accepted");
    assert!(error.to_string().contains(message), "{error}");
}

#[test]
fn diagnoses_duplicate_names_and_extra_markers() {
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter {
                #[attribute] fn count(&self) -> i32 { 0 }
                #[attribute(name = "COUNT")] fn other(&self) -> i32 { 1 }
            }
        },
        "duplicate or reserved Tango attribute `COUNT`",
    );
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[command(name = "Init")] fn reset(&mut self) {} }
        },
        "duplicate or reserved Tango command `Init`",
    );
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[attribute] #[command] fn count(&self) -> i32 { 0 } }
        },
        "only have one Tango marker",
    );
}

#[test]
fn diagnoses_unsupported_callback_signatures_and_options() {
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[attribute(write = missing)] fn count(&self) -> i32 { 0 } }
        },
        "setter must name a method",
    );
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[command] fn set(&mut self, ctx: &DeviceContext<'_>, value: i32) {} }
        },
        "must be the last argument",
    );
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[command] async fn reset(&mut self) {} }
        },
        "must be a synchronous",
    );
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[attribute(max_dim_y = 0)] fn values(&self) -> Vec<i32> { vec![] } }
        },
        "dimension must be a positive unsuffixed integer",
    );
    assert_rejected(
        quote!(),
        parse_quote! {
            impl Counter { #[attribute(max_dim_x = 3)] fn count(&self) -> i32 { 0 } }
        },
        "dimensions only apply",
    );
}

#[test]
fn diagnoses_conflicting_lifecycle_and_property_declarations() {
    assert_rejected(
        quote!(manual_impl),
        parse_quote! {
            impl Counter { #[init] fn start(&mut self) {} }
        },
        "use lifecycle methods in your DeviceImpl",
    );
    assert_rejected(
        quote!(property(name = "offset"), property(name = "Offset")),
        parse_quote! {
            impl Counter {}
        },
        "duplicate or reserved Tango property",
    );
}
