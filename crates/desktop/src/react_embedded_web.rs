use base64::{Engine, engine::general_purpose::STANDARD};
use rquickjs::{Ctx, Error, Function, Result, TypedArray};
use serde_json::json;
use url::Url;

pub(super) fn install<'js>(ctx: &Ctx<'js>) -> Result<()> {
    use jiff::{Timestamp, tz::TimeZone};
    use unicode_segmentation::UnicodeSegmentation;
    let globals = ctx.globals();
    globals.set(
        "dshrGraphemes",
        Function::new(ctx.clone(), |text: String| {
            json!(text.graphemes(true).collect::<Vec<_>>()).to_string()
        })?,
    )?;
    globals.set(
        "dshrZones",
        Function::new(ctx.clone(), || {
            json!(
                jiff::tz::db()
                    .available()
                    .map(|name| name.to_string())
                    .collect::<Vec<_>>()
            )
            .to_string()
        })?,
    )?;
    globals.set(
        "dshrZone",
        Function::new(ctx.clone(), |name: String| {
            let zone = if name.is_empty() {
                TimeZone::system()
            } else {
                TimeZone::get(&name).map_err(|_| Error::new_into_js("zone", "time zone"))?
            };
            Ok::<_, Error>(zone.iana_name().unwrap_or("UTC").to_owned())
        })?,
    )?;
    globals.set("dshrDate",Function::new(ctx.clone(),|ms:f64,name:String|{
        if !ms.is_finite(){return Err(Error::new_into_js("timestamp","date"));}
        let zone=TimeZone::get(&name).map_err(|_|Error::new_into_js("zone","time zone"))?;
        let local=Timestamp::from_millisecond(ms as i64).map_err(|_|Error::new_into_js("timestamp","date"))?.to_zoned_datetime(zone);
        let parts = json!({
            "year":local.year(), "month":local.month(), "day":local.day(),
            "hour":local.hour(), "minute":local.minute(), "second":local.second(),
            "timeZoneName":local.strftime("%Z").to_string(), "weekday":local.strftime("%a").to_string(),
        });
        Ok::<_,Error>(parts.to_string())
    })?)?;
    globals.set(
        "dshrUUID",
        Function::new(ctx.clone(), || {
            dshr_agent_core::new_id().map_err(|_| Error::new_into_js("random", "uuid"))
        })?,
    )?;
    globals.set(
        "dshrBytes",
        Function::new(ctx.clone(), |ctx: Ctx<'js>, text: String, encoded: bool| {
            let bytes = if encoded {
                STANDARD
                    .decode(text)
                    .map_err(|_| Error::new_into_js("base64", "bytes"))?
            } else {
                text.into_bytes()
            };
            TypedArray::<u8>::new(ctx, bytes)
        })?,
    )?;
    globals.set(
        "dshrUtf8End",
        Function::new(
            ctx.clone(),
            |data: TypedArray<'js, u8>, stream: bool, fatal: bool| {
                // SAFETY: data is rooted and no JS runs while its bytes are borrowed.
                let bytes = unsafe { data.as_bytes() }
                    .ok_or_else(|| Error::new_into_js("buffer", "bytes"))?;
                let mut offset = 0;
                while let Err(error) = std::str::from_utf8(&bytes[offset..]) {
                    offset += error.valid_up_to();
                    match error.error_len() {
                        None if stream => return Ok::<_, Error>(offset as f64),
                        _ if fatal => return Ok::<_, Error>(-1.0),
                        Some(len) => offset += len,
                        None => return Ok(bytes.len() as f64),
                    }
                }
                Ok(bytes.len() as f64)
            },
        )?,
    )?;
    globals.set(
        "dshrString",
        Function::new(ctx.clone(), |data: TypedArray<'js, u8>, encode: bool| {
            // SAFETY: the array is rooted for the duration of this synchronous callback.
            // No JS calls or writes occur while the slice is borrowed.
            let bytes =
                unsafe { data.as_bytes() }.ok_or_else(|| Error::new_into_js("buffer", "bytes"))?;
            Ok::<_, Error>(if encode {
                STANDARD.encode(bytes)
            } else {
                String::from_utf8_lossy(bytes).into_owned()
            })
        })?,
    )?;
    globals.set(
        "dshrByteLength",
        Function::new(ctx.clone(), |text: String| text.len())?,
    )?;
    globals.set(
        "dshrQuery",
        Function::new(ctx.clone(), |text: String| {
            json!(url::form_urlencoded::parse(text.as_bytes()).collect::<Vec<_>>()).to_string()
        })?,
    )?;
    globals.set("dshrUrl", Function::new(ctx.clone(), |text:String, base:String| {
        let base = Url::parse(&base).ok();
        let url = Url::options().base_url(base.as_ref()).parse(&text).map_err(|_| Error::new_into_js("input","URL"))?;
        let fields = json!({
            "href":url.as_str(),"origin":url.origin().ascii_serialization(),
            "protocol":format!("{}:",url.scheme()),"host":&url[url::Position::BeforeHost..url::Position::AfterPort],
            "hostname":url.host_str().unwrap_or_default(),"pathname":url.path(),
            "search":url.query().map(|q|format!("?{q}")).unwrap_or_default(),
            "hash":url.fragment().map(|f|format!("#{f}")).unwrap_or_default()
        });
        Ok::<_, Error>(fields.to_string())
    })?)?;
    Ok(())
}

#[test]
fn embedded_utf8_matches_reference_across_chunk_boundaries() {
    let runtime = rquickjs::Runtime::new().unwrap();
    let context = rquickjs::Context::full(&runtime).unwrap();
    context.with(|ctx| {
        install(&ctx).unwrap();
        ctx.eval::<(), _>(include_str!("../compat/react-embedded-web.mjs"))
            .unwrap();
        let actual = ctx
            .eval::<Vec<String>, _>(include_str!("../compat/utf8-cases.js"))
            .unwrap();
        let mut expected = vec!["中🙂文"; 14];
        expected.extend(["�", "中🙂文", "\u{feff}中🙂文", "TypeError", "中🙂文"]);
        assert_eq!(actual, expected);
    });
}
