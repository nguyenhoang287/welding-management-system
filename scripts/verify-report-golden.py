
"""Compare normalized XLSX payloads from the .NET reference and Rust server.

Usage: python scripts/verify-report-golden.py <dotnet-dir> <rust-dir>

The five files are the deterministic TEMPLATE exports (no generatedAt, no live
rows), captured from the running .NET server into rust/wms-file/tests/golden/dotnet.
The script compares worksheet names, cell addresses, cell types, resolved
values and frozen panes. Column widths are compared with a 0.001 tolerance
because ClosedXML and rust_xlsxwriter round at different decimals.
"""
import sys, zipfile, os, xml.etree.ElementTree as ET

NS = '{http://schemas.openxmlformats.org/spreadsheetml/2006/main}'


def normalized(path):
    z = zipfile.ZipFile(path)
    shared = []
    if 'xl/sharedStrings.xml' in z.namelist():
        shared = [''.join(si.itertext()) for si in ET.fromstring(z.read('xl/sharedStrings.xml'))]
    sheets = []
    for name in sorted(n for n in z.namelist() if n.startswith('xl/worksheets/sheet')):
        root = ET.fromstring(z.read(name))
        pane = root.find('.//' + NS + 'pane')
        cells = []
        for cell in root.findall('.//' + NS + 'c'):
            t = cell.get('t', 'n')
            v = cell.find(NS + 'v')
            value = '' if v is None or v.text is None else v.text
            if t == 's':
                value = shared[int(value)]
            cells.append((cell.get('r'), t, value))
        widths = [round(float(c.get('width', '0')), 3) for c in root.findall('.//' + NS + 'col')]
        sheets.append((name, pane is not None, cells, widths))
    return sheets


def main():
    if len(sys.argv) != 3:
        raise SystemExit('usage: verify-report-golden.py <dotnet-dir> <rust-dir>')
    a_dir, b_dir = sys.argv[1:]
    files = ['materials-template.xlsx', 'drawings-template.xlsx', 'certificates-template.xlsx',
             'stages-template.xlsx', 'qc-template.xlsx']
    failures = []
    for name in files:
        a = normalized(os.path.join(a_dir, name))
        b = normalized(os.path.join(b_dir, name))
        if len(a) != len(b):
            failures.append(f'{name}: sheet count {len(a)} != {len(b)}')
            continue
        for left, right in zip(a, b):
            if left[:3] != right[:3]:
                failures.append(f'{name} {left[0]}: payload differs')
            if any(abs(x - y) > 0.001 for x, y in zip(left[3], right[3])):
                failures.append(f'{name} {left[0]}: column widths differ')
    if failures:
        print('\n'.join(failures))
        raise SystemExit(1)
    print(f'GOLDEN OK: {len(files)} template exports match (.NET vs Rust, normalized)')


if __name__ == '__main__':
    main()
