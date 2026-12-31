use scarlett_flow::yaml_guard::{self, MAX_SOURCE_BYTES};

#[test]
fn source_limit_accepts_exact_boundary() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!(
        "payload: {}\n",
        "x".repeat(MAX_SOURCE_BYTES - "payload: \n".len())
    );
    assert_eq!(input.len(), MAX_SOURCE_BYTES);

    let document = yaml_guard::parse(&input)?;
    let payload = document.value["payload"].as_str().ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "payload is not a string")
    })?;
    assert_eq!(payload.len(), MAX_SOURCE_BYTES - "payload: \n".len());
    Ok(())
}

#[test]
fn source_limit_rejects_first_byte_over_boundary() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!(
        "payload: {}\n",
        "x".repeat(MAX_SOURCE_BYTES - "payload: \n".len() + 1)
    );
    assert_eq!(input.len(), MAX_SOURCE_BYTES + 1);

    let error = match yaml_guard::parse(&input) {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "expected source too large error",
            )
            .into())
        }
        Err(error) => error,
    };
    assert!(error.message.contains("source too large"));
    assert_eq!((error.line, error.column), (1, 1));
    Ok(())
}

#[test]
fn depth_limit_accepts_sixty_four_nested_collections() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!("{}value{}\n", "[".repeat(64), "]".repeat(64));

    let document = yaml_guard::parse(&input)?;
    let mut value = &document.value;
    for _ in 0..64 {
        value = &value[0];
    }
    assert_eq!(value, "value");
    Ok(())
}

#[test]
fn depth_limit_rejects_sixty_five_nested_collections() -> Result<(), Box<dyn std::error::Error>> {
    let input = format!("{}value{}\n", "[".repeat(65), "]".repeat(65));

    let error = match yaml_guard::parse(&input) {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "expected nesting too deep error",
            )
            .into())
        }
        Err(error) => error,
    };
    assert!(error.message.contains("nesting too deep"));
    Ok(())
}

#[test]
fn explicit_single_document_boundary_is_accepted() -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse("---\nname: one\n...\n")?;

    assert_eq!(document.value["name"], "one");
    Ok(())
}

#[test]
fn second_explicit_document_is_rejected_at_its_boundary() -> Result<(), Box<dyn std::error::Error>>
{
    let error = match yaml_guard::parse("---\nname: one\n---\nname: two\n") {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "expected multiple documents error",
            )
            .into())
        }
        Err(error) => error,
    };

    assert!(error.message.contains("multiple documents"));
    assert_eq!(error.line, 3);
    Ok(())
}

#[test]
fn block_scalar_keeps_alias_and_duplicate_key_text_literal(
) -> Result<(), Box<dyn std::error::Error>> {
    let document = yaml_guard::parse(
        "script: |\n  duplicate: first\n  duplicate: second\n  copied: *anchor\n  ---\n  ...\n",
    )?;

    assert_eq!(
        document.value["script"],
        "duplicate: first\nduplicate: second\ncopied: *anchor\n---\n...\n"
    );
    Ok(())
}

#[test]
fn folded_block_scalar_keeps_document_markers_literal() -> Result<(), Box<dyn std::error::Error>> {
    let document =
        yaml_guard::parse("message: >\n  ---\n  value: first\n  value: second\n  ...\n")?;

    assert_eq!(
        document.value["message"],
        "--- value: first value: second ...\n"
    );
    Ok(())
}

#[test]
fn duplicate_key_is_rejected_when_outside_block_scalar() -> Result<(), Box<dyn std::error::Error>> {
    let error = match yaml_guard::parse("script: |\n  key: one\n  key: two\nname: one\nname: two\n")
    {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "expected duplicate key error",
            )
            .into())
        }
        Err(error) => error,
    };

    assert!(error.message.contains("duplicate key"));
    assert_eq!(error.line, 5);
    Ok(())
}

#[test]
fn alias_is_rejected_when_outside_block_scalar() -> Result<(), Box<dyn std::error::Error>> {
    let error = match yaml_guard::parse("script: |\n  copied: *anchor\nvalue: *anchor\n") {
        Ok(_) => {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "expected alias error",
            )
            .into())
        }
        Err(error) => error,
    };

    assert!(error.message.contains("alias") || error.message.contains("anchor"));
    assert_eq!(error.line, 3);
    Ok(())
}
