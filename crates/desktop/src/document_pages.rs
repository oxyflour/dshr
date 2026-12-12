//! Rasterize only the requested page, on a background thread. WinRT receives
//! authorized bytes and never reopens the workspace path.
use super::{FileReply, RenderImage};
use dshr_agent_core::Cancellation;
use serde_json::json;
use std::{io, sync::Arc};
use windows::{
    Data::Pdf::{PdfDocument, PdfPageRenderOptions},
    Graphics::Imaging::BitmapEncoder,
    Storage::Streams::{DataReader, DataWriter, InMemoryRandomAccessStream},
    Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize},
};

// Conversion is scoped to one open document. Each page still requires a fresh
// authorized read, including after a profile change or an external file edit.
#[derive(Clone, Default)]
pub(super) struct Cache(Arc<std::sync::Mutex<Option<Converted>>>);

struct Converted {
    digest: [u8; 32],
    kit: serde_json::Value,
    pdf: Arc<[u8]>,
}

impl Cache {
    pub(super) fn page(
        &self,
        home: std::path::PathBuf,
        format: &str,
        bytes: &[u8],
        index: u32,
        cancel: &Cancellation,
    ) -> io::Result<FileReply> {
        use sha2::{Digest, Sha256};
        if format == "pdf" {
            return render(bytes, index, cancel);
        }
        let exe = crate::compatibility_host::desktop_installation()?;
        let mut kit = json!({});
        let mut lease = None;
        let mut runtime = None;
        if !crate::stock_turn::eligible(&home, None) {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()?;
            let (registrations, config) = rt.block_on(async {
                let services = dshr_plugin_host::DesktopRegistrations::open(
                    dshr_agent_core::plugin_runtime(),
                    &exe,
                    &home,
                )
                .await?;
                let mut rows = services
                    .require(&[("office-kit", "@deepseek-ai/dsh-office-kit")])
                    .await?;
                Ok::<_, io::Error>((services, rows.pop().ok_or(io::ErrorKind::PermissionDenied)?))
            })?;
            if !crate::input_catalog::literal(&config)
                && config
                    != json!({"outputDirectory":{"__jsExpr":"dshHomePath('office-kit', 'outputs')"}})
            {
                return Err(io::ErrorKind::PermissionDenied.into());
            }
            lease = Some(registrations);
            runtime = Some(rt);
            kit = config;
        }
        cancel.check()?;
        let digest: [u8; 32] = Sha256::digest(bytes).into();
        let mut cached = self.0.lock().unwrap_or_else(|e| e.into_inner());
        let pdf = match cached
            .as_ref()
            .filter(|entry| entry.digest == digest && entry.kit == kit)
        {
            Some(entry) => entry.pdf.clone(),
            None => {
                let pdf: Arc<[u8]> = dshr_agent_core::DesktopOffice::preview_pdf(
                    exe,
                    home,
                    kit.clone(),
                    format,
                    bytes,
                    cancel,
                )?
                .into();
                *cached = Some(Converted {
                    kit,
                    digest,
                    pdf: pdf.clone(),
                });
                pdf
            }
        };
        drop(cached);
        drop(lease);
        drop(runtime);
        render(&pdf, index, cancel)
    }
}

struct Apartment;

impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: Created only after RoInitialize succeeded on this synchronous call's thread.
        unsafe { RoUninitialize() };
    }
}

pub(super) fn render(bytes: &[u8], page: u32, cancel: &Cancellation) -> io::Result<FileReply> {
    cancel.check()?;
    // SAFETY: No COM objects escape the executor thread, and the guard balances initialization.
    unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.map_err(io::Error::other)?;
    let _apartment = Apartment;
    let (png, pages) = raster(bytes, page, cancel)?;
    cancel.check()?;
    let image: RenderImage = super::super::markdown_images::decode_image(&png)?;
    let size = image.size(0);
    Ok(FileReply::PreviewImage {
        result: json!({"ok": true, "value": {"page":page, "pages":pages,
            "width":size.width.0 as u32, "height":size.height.0 as u32}}),
        image: Some((image, Arc::from(png))),
    })
}

fn raster(bytes: &[u8], index: u32, cancel: &Cancellation) -> io::Result<(Vec<u8>, u32)> {
    let input = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&input.GetOutputStreamAt(0)?)?;
    writer.WriteBytes(bytes)?;
    if writer.StoreAsync()?.get()? as usize != bytes.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    writer.DetachStream()?;
    input.Seek(0)?;
    cancel.check()?;
    let doc = PdfDocument::LoadFromStreamAsync(&input)?.get()?;
    let pages = doc.PageCount()?;
    if index >= pages {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let page = doc.GetPage(index)?;
    let size = page.Size()?;
    if !(size.Width.is_finite() && size.Height.is_finite() && size.Width > 0. && size.Height > 0.) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let scale = (1600. / size.Width).min(2400. / size.Height);
    let options = PdfPageRenderOptions::new()?;
    options.SetDestinationWidth((size.Width * scale).round().clamp(1., 1600.) as u32)?;
    options.SetDestinationHeight((size.Height * scale).round().clamp(1., 2400.) as u32)?;
    options.SetBitmapEncoderId(BitmapEncoder::PngEncoderId()?)?;
    let output = InMemoryRandomAccessStream::new()?;
    cancel.check()?;
    page.RenderWithOptionsToStreamAsync(&output, &options)?
        .get()?;
    page.Close()?;
    cancel.check()?;
    let length = output.Size()?;
    if !(1..=24 * 1024 * 1024).contains(&length) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let reader = DataReader::CreateDataReader(&output.GetInputStreamAt(0)?)?;
    if reader.LoadAsync(length as u32)?.get()? as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    let mut png = vec![0; length as usize];
    reader.ReadBytes(&mut png)?;
    Ok((png, pages))
}

#[cfg(test)]
pub(super) fn fixture() -> String {
    use std::fmt::Write;
    let mut pdf = String::from("%PDF-1.4\n");
    let mut entries = String::from("0000000000 65535 f \n");
    for (i, body) in [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 2 /Kids [3 0 R 4 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /Resources << >> /MediaBox [0 0 100 120] /Contents 5 0 R >>",
        "<< /Type /Page /Parent 2 0 R /Resources << >> /MediaBox [0 0 200 100] /Contents 6 0 R >>",
        "<< /Length 25 >>\nstream\n1 0 0 rg 0 0 100 120 re f\nendstream",
        "<< /Length 25 >>\nstream\n0 0 1 rg 0 0 200 100 re f\nendstream",
    ]
    .iter()
    .enumerate()
    {
        writeln!(entries, "{:010} 00000 n ", pdf.len()).unwrap();
        writeln!(pdf, "{} 0 obj\n{body}\nendobj", i + 1).unwrap();
    }
    let offset = pdf.len();
    writeln!(
        pdf,
        "xref\n0 7\n{entries}trailer\n<< /Size 7 /Root 1 0 R >>\nstartxref\n{offset}\n%%EOF"
    )
    .unwrap();
    pdf
}

#[test]
fn renders_selected_page_only_and_rejects_invalid_indices() -> io::Result<()> {
    let data = fixture();
    let cancel = Cancellation::default();
    for (page, pixel) in [(0, [255, 0, 0]), (1, [0, 0, 255])] {
        let FileReply::PreviewImage {
            result,
            image: Some((_, bytes)),
        } = render(data.as_bytes(), page, &cancel)?
        else {
            panic!("missing page")
        };
        assert_eq!(result["value"]["pages"], 2);
        assert_eq!(result["value"]["page"], page);
        assert_eq!(
            image::load_from_memory(&bytes)
                .unwrap()
                .to_rgb8()
                .get_pixel(40, 40)
                .0,
            pixel
        );
    }
    assert!(render(data.as_bytes(), 2, &cancel).is_err());
    assert!(render(b"invalid", 0, &cancel).is_err());
    cancel.cancel();
    assert!(render(data.as_bytes(), 0, &cancel).is_err());
    Ok(())
}
