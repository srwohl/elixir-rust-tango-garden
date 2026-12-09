//! Source-level annotations for the ordinary Tango device builder.

use std::collections::{HashMap, HashSet};

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{quote, quote_spanned};
use syn::ext::IdentExt;
use syn::parse::Parser;
use syn::spanned::Spanned;
use syn::{
    parse_macro_input, parse_quote, Attribute, Error, FnArg, GenericArgument, Ident, ImplItem,
    ItemImpl, LitInt, LitStr, Meta, Path, PathArguments, Result, ReturnType, Signature, Type,
};

/// Generate `Self::class()` and the default device lifecycle implementation.
/// Method annotations are consumed by this macro, not exported independently.
#[proc_macro_attribute]
pub fn device(args: TokenStream, input: TokenStream) -> TokenStream {
    let input = parse_macro_input!(input as ItemImpl);
    expand(args.into(), input)
        .unwrap_or_else(Error::into_compile_error)
        .into()
}

struct DeviceOptions {
    server: Path,
    manual_impl: bool,
    properties: Vec<(LitStr, Option<LitStr>)>,
}

impl DeviceOptions {
    fn parse(args: Tokens) -> Result<Self> {
        let mut options = Self {
            server: parse_quote!(::tango_server),
            manual_impl: false,
            properties: Vec::new(),
        };
        let mut crate_set = false;
        let mut names = HashSet::new();
        syn::meta::parser(|meta| {
            if meta.path.is_ident("crate") && !crate_set {
                options.server = meta.value()?.parse()?;
                crate_set = true;
            } else if meta.path.is_ident("manual_impl") && !options.manual_impl {
                options.manual_impl = true;
            } else if meta.path.is_ident("property") {
                let mut name = None::<LitStr>;
                let mut default = None::<LitStr>;
                meta.parse_nested_meta(|field| {
                    if field.path.is_ident("name") && name.is_none() {
                        name = Some(field.value()?.parse()?);
                    } else if field.path.is_ident("default") && default.is_none() {
                        default = Some(field.value()?.parse()?);
                    } else {
                        return Err(field.error("expected one `name` and at most one `default`"));
                    }
                    Ok(())
                })?;
                let name = name.ok_or_else(|| meta.error("property requires `name = \"...\"`"))?;
                check_name(&name, &mut names, "property")?;
                options.properties.push((name, default));
            } else {
                return Err(meta.error("expected `crate`, `manual_impl`, or `property(...)`"));
            }
            Ok(())
        })
        .parse2(args)?;
        Ok(options)
    }
}

fn expand(args: Tokens, mut item: ItemImpl) -> Result<Tokens> {
    let options = DeviceOptions::parse(args)?;
    if item.trait_.is_some()
        || !item.generics.params.is_empty()
        || item.generics.where_clause.is_some()
    {
        return Err(Error::new(
            item.impl_token.span,
            "#[device] needs a non-generic inherent impl",
        ));
    }
    let server = &options.server;
    let signatures: HashMap<_, _> = item
        .items
        .iter()
        .filter_map(|member| match member {
            ImplItem::Fn(method) => Some((method.sig.ident.clone(), method.sig.clone())),
            _ => None,
        })
        .collect();
    if let Some(signature) = signatures
        .iter()
        .find_map(|(name, sig)| (name == "class").then_some(sig))
    {
        return Err(Error::new(
            signature.ident.span(),
            "#[device] generates `class()`; rename this method",
        ));
    }

    let mut registrations = Vec::new();
    for (name, default) in &options.properties {
        let defaults = match default {
            Some(value) => quote!([#value]),
            None => quote!(::core::iter::empty::<&str>()),
        };
        registrations.push(quote!(let class = class.property(#name, #defaults);));
    }
    let mut attribute_names = HashSet::new();
    let mut command_names = HashSet::from(["init".into(), "state".into(), "status".into()]);
    let mut init = None;
    let mut delete = None;
    for member in &mut item.items {
        let ImplItem::Fn(method) = member else {
            continue;
        };
        let Some(tag) = take_marker(&mut method.attrs)? else {
            continue;
        };
        let cfg = method
            .attrs
            .iter()
            .filter(|attr| attr.path().is_ident("cfg"));
        let signature = &method.sig;
        if tag.path().is_ident("attribute") {
            let opts = AttributeOptions::parse(&tag, signature)?;
            check_name(&opts.name, &mut attribute_names, "attribute")?;
            let name = &opts.name;
            let spec = opts.spec(signature, &signatures, server)?;
            registrations.push(quote!(#(#cfg)* let class = class.attribute(#name, #spec);));
        } else if tag.path().is_ident("command") {
            let (name, allowed) = command_options(&tag, signature)?;
            check_name(&name, &mut command_names, "command")?;
            let spec = command_spec(signature, server)?;
            let allowed = allowed.map(|method| quote!(.with_is_allowed(Self::#method)));
            registrations.push(quote!(#(#cfg)* let class = class.command(#name, #spec #allowed);));
        } else {
            if options.manual_impl {
                return Err(Error::new(
                    tag.span(),
                    "use lifecycle methods in your DeviceImpl with `manual_impl`",
                ));
            }
            if !matches!(tag.meta, Meta::Path(_)) {
                return Err(Error::new(tag.span(), "lifecycle marker takes no options"));
            }
            let is_init = tag.path().is_ident("init");
            let slot = if is_init { &mut init } else { &mut delete };
            if slot.is_some() {
                return Err(Error::new(tag.span(), "duplicate device lifecycle hook"));
            }
            let hook = lifecycle(signature, is_init, server)?;
            *slot = Some(quote!(#(#cfg)* #hook));
        }
    }

    item.items.push(parse_quote! {
        /// The attributes, commands and startup properties declared for this device.
        pub fn class() -> #server::device_class::DeviceClassSpec<Self> {
            let class = #server::device_class::DeviceClassSpec::new();
            #(#registrations)*
            class
        }
    });
    let lifecycle = if options.manual_impl {
        Tokens::new()
    } else {
        let ty = &item.self_ty;
        let cfg = item.attrs.iter().filter(|attr| attr.path().is_ident("cfg"));
        quote! {
            #(#cfg)*
            impl #server::device::DeviceImpl for #ty {
                #init
                #delete
            }
        }
    };
    Ok(quote!(#item #lifecycle))
}

fn take_marker(attrs: &mut Vec<Attribute>) -> Result<Option<Attribute>> {
    let mut marker = None;
    let mut i = 0;
    while i < attrs.len() {
        let path = attrs[i].path();
        if ["attribute", "command", "init", "delete"]
            .iter()
            .any(|name| path.is_ident(name))
        {
            if marker.is_some() {
                return Err(Error::new(
                    attrs[i].span(),
                    "a method can only have one Tango marker",
                ));
            }
            marker = Some(attrs.remove(i));
        } else {
            i += 1;
        }
    }
    Ok(marker)
}

fn default_name(signature: &Signature) -> LitStr {
    LitStr::new(&signature.ident.unraw().to_string(), signature.ident.span())
}

fn check_name(name: &LitStr, seen: &mut HashSet<String>, kind: &str) -> Result<()> {
    let value = name.value();
    if value.trim().is_empty() {
        return Err(Error::new(name.span(), format!("empty Tango {kind} name")));
    }
    if !seen.insert(value.to_ascii_lowercase()) {
        return Err(Error::new(
            name.span(),
            format!("duplicate or reserved Tango {kind} `{value}`"),
        ));
    }
    Ok(())
}

struct AttributeOptions {
    name: LitStr,
    write: Option<Ident>,
    allowed: Option<Ident>,
    manual: bool,
    max_x: Option<LitInt>,
    max_y: Option<LitInt>,
    metadata: Vec<(Path, LitStr)>,
}

impl AttributeOptions {
    fn parse(tag: &Attribute, signature: &Signature) -> Result<Self> {
        let mut opts = Self {
            name: default_name(signature),
            write: None,
            allowed: None,
            manual: false,
            max_x: None,
            max_y: None,
            metadata: Vec::new(),
        };
        let mut seen = HashSet::new();
        if !matches!(tag.meta, Meta::Path(_)) {
            tag.parse_nested_meta(|meta| {
                if !seen.insert(meta.path.get_ident().cloned()) {
                    return Err(meta.error("duplicate attribute option"));
                }
                let value = meta.value()?;
                if meta.path.is_ident("name") {
                    opts.name = value.parse()?;
                } else if meta.path.is_ident("write") {
                    opts.write = Some(value.parse()?);
                } else if meta.path.is_ident("is_allowed") {
                    opts.allowed = Some(value.parse()?);
                } else if meta.path.is_ident("change") {
                    let mode: LitStr = value.parse()?;
                    if mode.value() != "manual" {
                        return Err(Error::new(
                            mode.span(),
                            "only `change = \"manual\"` is supported",
                        ));
                    }
                    opts.manual = true;
                } else if meta.path.is_ident("max_dim_x") {
                    opts.max_x = Some(dimension(value.parse()?)?);
                } else if meta.path.is_ident("max_dim_y") {
                    opts.max_y = Some(dimension(value.parse()?)?);
                } else if ["label", "unit", "min_value", "max_value"]
                    .iter()
                    .any(|name| meta.path.is_ident(name))
                {
                    opts.metadata.push((meta.path, value.parse()?));
                } else {
                    return Err(meta.error("unknown Tango attribute option"));
                }
                Ok(())
            })?;
        }
        Ok(opts)
    }

    fn spec(
        &self,
        signature: &Signature,
        signatures: &HashMap<Ident, Signature>,
        server: &Path,
    ) -> Result<Tokens> {
        let (args, context) = method_args(signature)?;
        if !args.is_empty() || context {
            return Err(Error::new(
                signature.inputs.span(),
                "an attribute getter only takes `&self` or `&mut self`",
            ));
        }
        let output = Output::parse(signature)?;
        let returned = output.ty.ok_or_else(|| {
            Error::new(signature.span(), "an attribute getter must return a value")
        })?;
        let explicit_metadata = named_type(returned, "AttrValue");
        let value = if explicit_metadata {
            first_type_arg(returned).ok_or_else(|| {
                Error::new(
                    returned.span(),
                    "write `AttrValue<T>` with the attribute type",
                )
            })?
        } else {
            returned
        };
        let method = &signature.ident;
        let call = quote!(Self::#method(device));
        let read = if output.fallible {
            quote!(|device: &mut Self| #call.map(::core::convert::Into::into))
        } else {
            quote!(|device: &mut Self| ::core::result::Result::Ok(::core::convert::Into::into(#call)))
        };
        let builder = quote!(#server::attribute::TypedAttribute::<Self, #value>);
        let ctor = match (
            named_type(value, "Vec"),
            named_type(value, "Image"),
            &self.max_x,
            &self.max_y,
        ) {
            (true, _, Some(x), None) => quote!(#builder::try_spectrum(#x, #read)),
            (_, true, Some(x), Some(y)) => quote!(#builder::try_image(#x, #y, #read)),
            (true, _, _, _) => {
                return Err(Error::new(
                    value.span(),
                    "a spectrum needs `max_dim_x` only",
                ))
            }
            (_, true, _, _) => {
                return Err(Error::new(
                    value.span(),
                    "an image needs `max_dim_x` and `max_dim_y`",
                ))
            }
            (_, _, None, None) if !output.fallible && !explicit_metadata => {
                quote!(#builder::scalar(|device: &mut Self| #call))
            }
            (_, _, None, None) => quote!(#builder::try_scalar(#read)),
            _ => {
                return Err(Error::new(
                    value.span(),
                    "dimensions only apply to `Vec<T>` or `Image<T>`",
                ))
            }
        };
        let setter = self
            .write
            .as_ref()
            .map(|name| {
                let sig = signatures.get(name).ok_or_else(|| {
                    Error::new(
                        name.span(),
                        "setter must name a method in this #[device] impl",
                    )
                })?;
                setter_spec(sig)
            })
            .transpose()?;
        let allowed = self
            .allowed
            .as_ref()
            .map(|name| quote!(.with_is_allowed(Self::#name)));
        let manual = self.manual.then(|| quote!(.manual_change_events()));
        let metadata = self
            .metadata
            .iter()
            .map(|(key, value)| quote!(.#key(#value)));
        Ok(quote_spanned!(method.span()=> #ctor #setter #allowed #manual #(#metadata)*))
    }
}

fn dimension(lit: LitInt) -> Result<LitInt> {
    if lit.base10_parse::<i32>().is_ok_and(|dim| dim > 0) && lit.suffix().is_empty() {
        Ok(lit)
    } else {
        Err(Error::new(
            lit.span(),
            "dimension must be a positive unsuffixed integer that fits in i32",
        ))
    }
}

fn setter_spec(signature: &Signature) -> Result<Tokens> {
    let (args, context) = method_args(signature)?;
    if args.len() != 1 {
        return Err(Error::new(
            signature.inputs.span(),
            "a setter takes one value and optionally a trailing &DeviceContext",
        ));
    }
    let method = &signature.ident;
    let output = Output::parse(signature)?;
    output.require_unit("a setter")?;
    if context {
        let body = output.result(quote!(Self::#method(device, value, ctx)));
        Ok(quote!(.with_write_context(|device, value, ctx| #body)))
    } else if output.fallible {
        Ok(quote!(.with_write(|device, value| Self::#method(device, value))))
    } else {
        Ok(quote!(.with_setter(|device, value| Self::#method(device, value))))
    }
}

fn command_options(tag: &Attribute, signature: &Signature) -> Result<(LitStr, Option<Ident>)> {
    let mut name = None;
    let mut allowed = None;
    if !matches!(tag.meta, Meta::Path(_)) {
        tag.parse_nested_meta(|meta| {
            if meta.path.is_ident("name") && name.is_none() {
                name = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("is_allowed") && allowed.is_none() {
                allowed = Some(meta.value()?.parse()?);
            } else {
                return Err(meta.error("expected `name` or `is_allowed`, at most once each"));
            }
            Ok(())
        })?;
    }
    Ok((name.unwrap_or_else(|| default_name(signature)), allowed))
}

fn command_spec(signature: &Signature, server: &Path) -> Result<Tokens> {
    let (args, context) = method_args(signature)?;
    if args.len() > 1 {
        return Err(Error::new(
            signature.inputs.span(),
            "a command takes at most one Tango argument and an optional trailing &DeviceContext",
        ));
    }
    let method = &signature.ident;
    let (input, input_arg) = match args.first() {
        Some(ty) => (quote!(input: #ty), quote!(, input)),
        None => (quote!(_: ()), quote!()),
    };
    let output = Output::parse(signature)?;
    if context {
        let body = output.result(quote!(Self::#method(device #input_arg, ctx)));
        Ok(
            quote_spanned!(method.span()=> #server::device_class::CommandSpec::typed_with_context(|device: &mut Self, #input, ctx| #body)),
        )
    } else {
        let body = output.result(quote!(Self::#method(device #input_arg)));
        Ok(
            quote_spanned!(method.span()=> #server::device_class::CommandSpec::typed(|device: &mut Self, #input| #body)),
        )
    }
}

fn lifecycle(signature: &Signature, is_init: bool, server: &Path) -> Result<Tokens> {
    let (args, context) = method_args(signature)?;
    if !args.is_empty() || (!is_init && context) {
        return Err(Error::new(
            signature.inputs.span(),
            "only #[init] may take a &DeviceContext; lifecycle hooks take no other arguments",
        ));
    }
    let method = &signature.ident;
    let output = Output::parse(signature)?;
    output.require_unit("a lifecycle hook")?;
    if context {
        let body = output.result(quote!(Self::#method(self, ctx)));
        Ok(
            quote!(fn init_device_with_context(&mut self, ctx: &#server::device::DeviceContext<'_>) -> ::core::result::Result<(), #server::DevFailed> { #body }),
        )
    } else {
        let name = if is_init {
            quote!(init_device)
        } else {
            quote!(delete_device)
        };
        let body = output.result(quote!(Self::#method(self)));
        Ok(quote!(fn #name(&mut self) -> ::core::result::Result<(), #server::DevFailed> { #body }))
    }
}

fn method_args(signature: &Signature) -> Result<(Vec<&Type>, bool)> {
    if signature.asyncness.is_some()
        || signature.unsafety.is_some()
        || signature.abi.is_some()
        || !signature.generics.params.is_empty()
        || signature.generics.where_clause.is_some()
    {
        return Err(Error::new(
            signature.span(),
            "a Tango callback must be a synchronous, safe, non-generic Rust method",
        ));
    }
    if !signature
        .receiver()
        .is_some_and(|receiver| receiver.reference.is_some() && receiver.colon_token.is_none())
    {
        return Err(Error::new(
            signature.inputs.span(),
            "a Tango callback needs `&self` or `&mut self`",
        ));
    }
    let mut args: Vec<_> = signature
        .inputs
        .iter()
        .skip(1)
        .filter_map(|arg| match arg {
            FnArg::Typed(argument) => Some(argument.ty.as_ref()),
            FnArg::Receiver(_) => None,
        })
        .collect();
    let context = args.last().is_some_and(|ty| is_context(ty));
    if context {
        args.pop();
    }
    if let Some(arg) = args.iter().find(|ty| is_context(ty)) {
        return Err(Error::new(
            arg.span(),
            "&DeviceContext must be the last argument",
        ));
    }
    Ok((args, context))
}

fn is_context(ty: &Type) -> bool {
    matches!(ty, Type::Reference(reference) if reference.mutability.is_none() && named_type(&reference.elem, "DeviceContext"))
}

fn named_type(ty: &Type, name: &str) -> bool {
    matches!(ty, Type::Path(path) if path.qself.is_none() && path.path.segments.last().is_some_and(|segment| segment.ident == name))
}

fn first_type_arg(ty: &Type) -> Option<&Type> {
    let Type::Path(path) = ty else { return None };
    let PathArguments::AngleBracketed(args) = &path.path.segments.last()?.arguments else {
        return None;
    };
    match args.args.first()? {
        GenericArgument::Type(first) => Some(first),
        _ => None,
    }
}

struct Output<'a> {
    ty: Option<&'a Type>,
    fallible: bool,
}

#[cfg(test)]
mod tests;

impl<'a> Output<'a> {
    fn parse(signature: &'a Signature) -> Result<Self> {
        let ReturnType::Type(_, ty) = &signature.output else {
            return Ok(Self {
                ty: None,
                fallible: false,
            });
        };
        let (ty, fallible) = if named_type(ty, "Result") {
            (
                first_type_arg(ty).ok_or_else(|| {
                    Error::new(
                        ty.span(),
                        "write `Result<T, DevFailed>` with the callback output type",
                    )
                })?,
                true,
            )
        } else {
            (ty.as_ref(), false)
        };
        Ok(Self {
            ty: Some(ty),
            fallible,
        })
    }

    fn result(&self, call: Tokens) -> Tokens {
        if self.fallible {
            call
        } else {
            quote!(::core::result::Result::Ok(#call))
        }
    }

    fn require_unit(&self, kind: &str) -> Result<()> {
        match self.ty {
            None => Ok(()),
            Some(Type::Tuple(tuple)) if tuple.elems.is_empty() => Ok(()),
            Some(ty) => Err(Error::new(
                ty.span(),
                format!("{kind} must return `()` or `Result<(), DevFailed>`"),
            )),
        }
    }
}
