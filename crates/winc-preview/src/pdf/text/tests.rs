//! `text` 的测试：从内容流取出文字和位置，按位置选词、选行和复制。

use super::*;

/// 写一页 US Letter 大小（612 × 792 点）的 PDF，用未嵌入的 Helvetica 显示内容流 `content`。
fn one_page(content: &str) -> Arc<Vec<u8>> {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_owned(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_owned(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
         /Resources << /Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >> \
         >> >>"
            .to_owned(),
        format!(
            "<< /Length {} >>\nstream\n{content}\nendstream",
            content.len()
        ),
    ];
    let mut out = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (k, body) in objects.iter().enumerate() {
        offsets.push(out.len());
        out.extend(format!("{} 0 obj\n{body}\nendobj\n", k + 1).as_bytes());
    }
    let xref = out.len();
    out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        out.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    out.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    Arc::new(out)
}

/// 第一行的两个词由位移隔开（TeX 的写法，没有空格字形），第二行带着空格字形。
#[test]
fn text_and_positions_come_from_the_content_stream() {
    let pdf = one_page(
        "BT /F1 20 Tf 72 700 Td (Hello) Tj 80 0 Td (World) Tj ET \
         BT /F1 20 Tf 72 650 Td (Second line) Tj ET",
    );
    let doc = TextDocument::new(pdf).unwrap();
    assert_eq!(doc.page_count(), 1);
    let text = doc.page(0).unwrap();
    assert_eq!(text.copy(0, text.len()), "Hello World\nSecond line");

    // 「H」在 x = 72 起、基线 y = 792 - 700 = 92 处；右半边对应它之后的边界。
    let h = text.glyphs()[0];
    assert!((h.left - 72.0).abs() < 0.5 && h.top < 92.0 && h.bottom > 92.0);
    assert_eq!(text.boundary_at(h.right - 1.0, 90.0), 1);
    assert_eq!(text.boundary_at(h.left - 30.0, 90.0), 0);
    // 两行之间靠近第二行的位置落在第二行上。
    assert_eq!(text.boundary_at(0.0, 140.0), "HelloWorld".len());

    let world = text.word_at(6);
    assert_eq!(text.copy(world.0, world.1), "World");
    let second = text.line_at(12);
    assert_eq!(text.copy(second.0, second.1), "Second line");
    assert_eq!(text.marks(3, 12).len(), 2);
}
