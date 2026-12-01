#[cfg(windows)]
#[path = "../src/web_markdown.rs"]
mod web_markdown;

#[cfg(windows)]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    use std::{env, fs::File, io};

    #[derive(serde::Deserialize)]
    struct Sample {
        name: String,
        source: String,
        expected: Option<String>,
    }

    let path = env::args_os().nth(1).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "pass the locked Markdown oracle JSON",
        )
    })?;
    let samples: Vec<Sample> = serde_json::from_reader(File::open(path)?)?;
    let mut matched = 0;
    let mut fallback = 0;
    for sample in samples {
        let result = web_markdown::render(&sample.source);
        if result != sample.expected {
            return Err(io::Error::other(format!(
                "{}: expected {:?}, observed {result:?}",
                sample.name, sample.expected
            ))
            .into());
        }
        if result.is_some() {
            matched += 1;
        } else {
            fallback += 1;
        }
    }
    println!(
        "{}",
        serde_json::json!({"matched": matched, "fallback": fallback})
    );
    Ok(())
}

#[cfg(not(windows))]
fn main() {
    eprintln!("The Markdown conformance probe targets the Windows CLI.");
    std::process::exit(1);
}
