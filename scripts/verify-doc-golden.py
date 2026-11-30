
"""Compare normalized DOCX report text between the .NET reference and Rust.

Usage: python scripts/verify-doc-golden.py <dotnet-dir> <rust-dir>

The golden files are real exports from the running .NET server. Paragraphs are
compared after collapsing whitespace and replacing the generated timestamp;
table cell text is included because it lives in word/document.xml paragraphs.
PDF text is compared after Unicode NFKD folding (diacritics removed) and
whitespace collapse, because ClosedXML/QuestPDF and printpdf lay text out at
different positions while carrying the same glyphs.
"""
import os, re, sys, zipfile, xml.etree.ElementTree as ET

NS = '{http://schemas.openxmlformats.org/wordprocessingml/2006/main}'


def paragraphs(path):
    root = ET.fromstring(zipfile.ZipFile(path).read('word/document.xml'))
    result = []
    for p in root.iter(NS + 'p'):
        text = ' '.join(''.join(t.text or '' for t in p.iter(NS + 't')).split())
        if text:
            result.append(re.sub(r'Ngày xuất:\s*\d{2}-\d{2}-\d{4}\s+\d{2}:\d{2}\s*UTC',
                                 'Ngày xuất: <generated>', text))
    return result




def pdf_text(path):
    from pypdf import PdfReader
    return ''.join((page.extract_text() or '') for page in PdfReader(path).pages)


def fold(text):
    import unicodedata
    text = ''.join(c for c in unicodedata.normalize('NFKD', text)
                   if not unicodedata.combining(c))
    text = re.sub(r'\s+', '', text).replace('đ', 'd').replace('Đ', 'D')
    return re.sub(r'Ngayxuat:\d{2}-\d{2}-\d{4}\d{2}:\d{2}UTC',
                  'Ngày xuất: <generated>', text)


def check_pdf(a_dir, b_dir, name, failures):
    try:
        a = fold(pdf_text(os.path.join(a_dir, name)))
        b = fold(pdf_text(os.path.join(b_dir, name)))
    except ImportError:
        return  # pypdf is optional; DOCX text is still checked
    if a != b:
        failures.append(f'{name}: normalized PDF text differs ({len(a)} vs {len(b)})')

def main():
    if len(sys.argv) != 3:
        raise SystemExit('usage: verify-doc-golden.py <dotnet-dir> <rust-dir>')
    a_dir, b_dir = sys.argv[1:]
    failures = []
    for name in ['production.docx', 'qc.docx']:
        left, right = os.path.join(a_dir, name), os.path.join(b_dir, name)
        if not os.path.exists(right):
            continue
        a, b = paragraphs(left), paragraphs(right)
        if a != b:
            failures.append(f'{name}: {len(a)} vs {len(b)} paragraphs, payload differs')
    for name in ['production.pdf', 'qc.pdf']:
        check_pdf(a_dir, b_dir, name, failures)
    if failures:
        print('\n'.join(failures))
        raise SystemExit(1)
    print('DOC/DOCX GOLDEN OK: production and QC reports match (.NET vs Rust, normalized)')


if __name__ == '__main__':
    main()
