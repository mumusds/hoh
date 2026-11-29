#!/usr/bin/env python3
"""Generate the terminal width corpus from the locked Unicode data (CR-028 §4 rule 1).

The corpus is exactly the union, deduplicated by raw code point sequence and never normalised, of five parts:

1. Every assigned, non-control single code point of the locked UnicodeData.txt. A line is one assigned code point; a
   pair of consecutive lines whose names end in ", First>" and ", Last>" assigns every code point from First to Last
   inclusive with that pair's General_Category (in 16.0.0 the CJK ideograph blocks and extensions, Hangul syllables,
   Tangut, the surrogate blocks and the private use areas). A First without its Last, or a pair whose names or
   categories differ, is refused. "Control" is General_Category Cc, the Unicode category named Control (C0, DEL and
   C1): excluded. Cs (surrogates) is excluded as well: a surrogate is no Unicode scalar value and has no UTF-8 form,
   and CR-028 identifies every item by its exact UTF-8 bytes. Co (private use) is excluded too: CR-028 counts UCD
   16.0's assigned, non-control single code points as 154998, which is General_Category not Cc, Cs or Co, and a
   private-use character has no standard glyph to measure. Cn (reserved code points and noncharacters) has no line
   in UnicodeData.txt, so it is not assigned. Cf (format: ZWJ, soft hyphen, bidirectional formatting) is assigned
   with category Format, not Control, so it is included; measuring it is what lets the renderer send a zero-width
   one to the fallback.
2. Every RGI sequence of emoji-test.txt: its fully-qualified lines, since the file states that "the RGI set is
   covered by the listed fully-qualified emoji"; minimally-qualified and unqualified lines are forms of RGI elements
   missing presentation selectors (UTS #51 ED-18a, ED-19), not RGI. The component lines (skin tones, hair) are taken
   as well; they are single code points already in part 1, so they leave the union unchanged.
3. Every VS15/VS16 pair of emoji-variation-sequences.txt.
4. The named clusters of the CR-028 §4 rule 1 sentence "点名簇保留…只作追加回归", copied exactly (NAMED below; the
   bundle test checks them against the CR text). Four phrases name categories, not literals; each is derived from
   the locked data: "家庭变体" every fully-qualified emoji-test line named "family" or "family: …"; "各肤色修饰符" the
   component lines named "… skin tone" and the CR's 👍 followed by each of them; "其他区域指示符对" every ordered pair
   of the 26 REGIONAL INDICATOR SYMBOL LETTER code points (a pair forms one grapheme whether or not it is a flag);
   "多重组合符和孤立组合符" every single code point of category Mn, Mc or Me (an isolated combining mark) and the full
   canonical decomposition (UnicodeData.txt field 5 without a <tag>, applied recursively) of every code point whose
   decomposition is a base followed by two or more combining marks.
5. All printable ASCII, U+0020..U+007E.

Single code points are written as lossless contiguous inclusive ranges, sequences separately with their sources; no
item carries a width. Nothing comes from the machine's Unicode library. The locked files are read only after their
sizes and sha256 match tests/fixtures/terminal-width/manifest.json.

Usage: gen_corpus.py           write corpus.json and the manifest's corpus entry
       gen_corpus.py --check   exit 1 unless both are what the locked data generates
"""
from __future__ import annotations

import argparse
import hashlib
import json
import re
import sys
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
MANIFEST = 'tests/fixtures/terminal-width/manifest.json'
CORPUS = 'tests/fixtures/terminal-width/corpus.json'
GENERATOR = 'tools/terminal-width/gen_corpus.py'
DATA_DIR = 'tests/fixtures/terminal-width/ucd/'
EXCLUDED_CATEGORIES = ('Cc', 'Cs', 'Co')
RGI_STATUSES = ('fully-qualified', 'component')
COMBINING = ('Mn', 'Mc', 'Me')
PRINTABLE_ASCII = (0x20, 0x7E)
MAX_CODE_POINT = 0x10FFFF


class DataError(Exception):
    """The locked data is not what the manifest records, or not in the form this generator reads."""


def words(text: str) -> tuple[str, str]:
    """Descriptive words of the CR sentence: no cluster."""
    return ('words', text)


def cluster(text: str) -> tuple[str, str]:
    """A cluster the CR sentence names, written with escapes so selectors and joiners are visible."""
    return ('cluster', text)


# The CR-028 §4 rule 1 sentence, phrase by phrase in its order: NAMED_START, the phrases joined by PHRASE_SEPARATOR,
# TAIL_SEPARATOR, the tail phrase, NAMED_END. Each phrase is (id, parts, derivation or None).
NAMED_START = '点名簇保留'
NAMED_END = '只作追加回归'
PHRASE_SEPARATOR = '、'
TAIL_SEPARATOR = '；'
NAMED = [
    ('chinese-and-fullwidth-punctuation', [words('中文正文与全角标点“'), cluster('，'), cluster('。'),
                                          cluster('、'), cluster('《'), cluster('》'), words('”')], None),
    ('ambiguous', [words('Ambiguous的'), cluster('“'), cluster('”'), cluster('—'), cluster('…'),
                   cluster('├'), cluster('─'), cluster('│'), cluster('α'), cluster('β'),
                   cluster('→'), cluster('★'), cluster('✓'), words('及'), cluster('‘'),
                   cluster('’'), cluster('·')], None),
    ('hoh-interface', [words('HoH界面的'), cluster('↑'), cluster('↓'), words('和'), cluster('┌'),
                       cluster('┐'), cluster('└'), cluster('┘')], None),
    ('emoji', [cluster('\U0001f642'), cluster('✅')], None),
    ('airplane', [cluster('\u2708\ufe0e'), words('/'), cluster('\u2708\ufe0f')], None),
    ('heart', [cluster('\u2764\ufe0e'), words('/'), cluster('\u2764\ufe0f')], None),
    ('warning', [cluster('\u26a0\ufe0e'), words('/'), cluster('\u26a0\ufe0f')], None),
    ('play', [cluster('\u25b6\ufe0e'), words('/'), cluster('\u25b6\ufe0f')], None),
    ('technologist', [cluster('\U0001f469\u200d\U0001f4bb')], None),
    ('family', [cluster('\U0001f468\u200d\U0001f469\u200d\U0001f467\u200d\U0001f466'), words('及家庭变体')], 'family'),
    ('skin-tone', [cluster('\U0001f44d\U0001f3fb'), words('/'), cluster('\U0001f44d\U0001f3fd'), words('及各肤色修饰符')],
     'skin-tone'),
    ('regional-indicator', [cluster('\U0001f1fa\U0001f1f8'), words('及其他区域指示符对')], 'regional-indicator'),
    ('combining', [cluster('e\u0301'), words('/多重组合符和孤立组合符')], 'combining'),
]
TAIL = ('chinese-regression',
        [words('中文示例“')] + [cluster(c) for c in '中文终端工作台、需求审查、任务状态、输入输出、证据与恢复'] + [words('”')],
        None)
DERIVATIONS = {
    'family': 'every fully-qualified emoji-test.txt line named "family" or "family: ..."',
    'skin-tone': 'the emoji-test.txt component lines named "... skin tone", alone and after the named base U+1F44D',
    'regional-indicator': 'every ordered pair of the REGIONAL INDICATOR SYMBOL LETTER code points of UnicodeData.txt',
    'combining': 'every single code point of General_Category Mn, Mc or Me, and the full canonical decomposition of '
                 'every code point that decomposes to a base followed by two or more combining marks',
}
RULES = [
    'Union, deduplicated by raw code point sequence and never normalised, of the parts below (CR-028 §4 rule 1).',
    'Every assigned single code point of UnicodeData.txt (First/Last ranges expanded) except General_Category Cc '
    '(control), Cs (surrogate, no UTF-8 form) and Co (private use): the 154998 of CR-028; Cn has no entry; Cf is '
    'assigned and not control.',
    'Every RGI sequence of emoji-test.txt: the fully-qualified lines (the file: "The RGI set is covered by the listed '
    'fully-qualified emoji") and the component lines; not the minimally-qualified or unqualified ones.',
    'Every VS15/VS16 pair of emoji-variation-sequences.txt.',
    'The named clusters of the CR-028 §4 rule 1 sentence, with its category phrases derived from the locked data.',
    'All printable ASCII, U+0020..U+007E.',
]


def hex_cp(cp: int) -> str:
    return f'{cp:04X}'


def label(item: tuple[int, ...]) -> str:
    return ' '.join(hex_cp(cp) for cp in item)


def parse_cp(text: str) -> int:
    if not re.fullmatch(r'[0-9A-F]{4,6}', text):
        raise DataError(f'not a code point: {text!r}')
    cp = int(text, 16)
    if cp > MAX_CODE_POINT:
        raise DataError(f'beyond U+10FFFF: {text}')
    return cp


def read_locked(root: Path, entry: dict) -> bytes:
    return (root / entry['path']).read_bytes()


def load_manifest(root: Path) -> dict:
    return json.loads((root / MANIFEST).read_text(encoding='utf-8'))


def locked_data(root: Path) -> dict:
    """The locked files as text, each read only after its size and sha256 match the manifest."""
    unicode = load_manifest(root)['unicode']
    files, digests = {}, []
    for entry in unicode['files']:
        name, path = entry['name'], entry['path']
        if not path.startswith(DATA_DIR + unicode['version'] + '/') or '..' in Path(path).parts:
            raise DataError(f'{name}: {path} is not in the locked data directory')
        data = read_locked(root, entry)
        if len(data) != entry['bytes'] or hashlib.sha256(data).hexdigest() != entry['sha256']:
            raise DataError(f'{name}: size or sha256 differs from {MANIFEST}')
        files[name] = data.decode('utf-8')
        digests.append({'name': name, 'sha256': entry['sha256']})
    return {'version': unicode['version'], 'emoji_version': unicode['emoji_version'], 'files': files,
            'digests': digests}


def unicode_data(text: str) -> dict:
    """General_Category of every assigned code point, the names of single lines and canonical decompositions."""
    categories, names, decompositions = {}, {}, {}
    lines = text.splitlines()
    previous, i = -1, 0
    while i < len(lines):
        fields = lines[i].split(';')
        if len(fields) != 15:
            raise DataError(f'UnicodeData.txt line {i + 1}: {len(fields)} fields')
        cp, name, category = parse_cp(fields[0]), fields[1], fields[2]
        if cp <= previous:
            raise DataError(f'UnicodeData.txt line {i + 1}: {hex_cp(cp)} out of order')
        if name.endswith(', First>'):
            last = lines[i + 1].split(';') if i + 1 < len(lines) else []
            if (len(last) != 15 or last[1] != name[:-len('First>')] + 'Last>' or last[2] != category
                    or parse_cp(last[0]) < cp):
                raise DataError(f'UnicodeData.txt line {i + 1}: {name} without its Last line')
            end = parse_cp(last[0])
            for c in range(cp, end + 1):
                categories[c] = category
            previous, i = end, i + 2
            continue
        if name.endswith(', Last>'):
            raise DataError(f'UnicodeData.txt line {i + 1}: {name} without its First line')
        categories[cp] = category
        names[cp] = name
        if fields[5] and not fields[5].startswith('<'):
            decompositions[cp] = [parse_cp(x) for x in fields[5].split()]
        previous, i = cp, i + 1
    return {'categories': categories, 'names': names, 'decompositions': decompositions}


EMOJI_LINE = re.compile(r'^([0-9A-F]{4,6}(?: [0-9A-F]{4,6})*) *; ([a-z-]+) *# (\S+) E\d+\.\d+ (.+)$')


def emoji_test(text: str) -> list[tuple[tuple[int, ...], str, str]]:
    """(code points, status, name) of every data line; the status counts must equal the file's footer."""
    entries, footer, in_footer = [], {}, False
    for n, line in enumerate(text.splitlines(), 1):
        if line == '# Status Counts':
            in_footer = True
        elif in_footer and (m := re.fullmatch(r'# ([a-z-]+) : (\d+)', line)):
            footer[m.group(1)] = int(m.group(2))
        elif line and not line.startswith('#'):
            m = EMOJI_LINE.match(line)
            if not m:
                raise DataError(f'emoji-test.txt line {n}: unreadable: {line!r}')
            entries.append((tuple(parse_cp(x) for x in m.group(1).split()), m.group(2), m.group(4)))
    parsed = Counter(status for _, status, _ in entries)
    for status in sorted(set(parsed) | set(footer)):
        if parsed[status] != footer.get(status):
            raise DataError(f'emoji-test.txt {status}: {parsed[status]} parsed, footer {footer.get(status)}')
    return entries


def variation_sequences(text: str) -> list[tuple[int, int]]:
    pairs = []
    styles = {0xFE0E: 'text style', 0xFE0F: 'emoji style'}
    for n, line in enumerate(text.splitlines(), 1):
        if not line or line.startswith('#'):
            continue
        fields = [f.strip() for f in line.split('#', 1)[0].split(';')]
        cps = [parse_cp(x) for x in fields[0].split()]
        if len(cps) != 2 or styles.get(cps[1]) != fields[1]:
            raise DataError(f'emoji-variation-sequences.txt line {n}: not a VS15/VS16 pair: {line!r}')
        pairs.append((cps[0], cps[1]))
    return pairs


def full_decomposition(cp: int, decompositions: dict[int, list[int]]) -> list[int]:
    if cp not in decompositions:
        return [cp]
    return [x for part in decompositions[cp] for x in full_decomposition(part, decompositions)]


def derive(kind: str, literals: list[tuple[int, ...]], ucd: dict, emoji: list) -> list[tuple[int, ...]]:
    categories = ucd['categories']
    if kind == 'family':
        return [cps for cps, status, name in emoji
                if status == 'fully-qualified' and (name == 'family' or name.startswith('family: '))]
    if kind == 'skin-tone':
        modifiers = [cps for cps, status, name in emoji if status == 'component' and name.endswith(' skin tone')]
        bases = sorted({item[0] for item in literals})
        return modifiers + [(base,) + m for base in bases for m in modifiers]
    if kind == 'regional-indicator':
        letters = sorted(cp for cp, name in ucd['names'].items() if name.startswith('REGIONAL INDICATOR SYMBOL LETTER '))
        return [(a, b) for a in letters for b in letters]
    if kind == 'combining':
        isolated = [(cp,) for cp in sorted(categories) if categories[cp] in COMBINING]
        multiple = set()
        for cp in ucd['decompositions']:
            full = full_decomposition(cp, ucd['decompositions'])
            if len(full) >= 3 and all(categories.get(x) in COMBINING for x in full[1:]):
                multiple.add(tuple(full))
        return isolated + sorted(multiple)
    raise DataError(f'unknown derivation {kind}')


def named_phrases() -> list[tuple[str, list[tuple[str, str]], str | None]]:
    return NAMED + [TAIL]


def named_sentence() -> str:
    """The CR-028 §4 rule 1 sentence the named clusters are copied from, rebuilt from NAMED."""
    text = lambda parts: ''.join(t for _, t in parts)
    return (NAMED_START + PHRASE_SEPARATOR.join(text(parts) for _, parts, _ in NAMED) + TAIL_SEPARATOR
            + text(TAIL[1]) + NAMED_END)


def named_words() -> list[str]:
    return [t for _, parts, _ in named_phrases() for kind, t in parts if kind == 'words']


def union_parts(data: dict) -> tuple[set[int], dict[tuple[int, ...], set[str]], list[dict]]:
    files = data['files']
    ucd = unicode_data(files['UnicodeData.txt'])
    emoji = emoji_test(files['emoji-test.txt'])
    singles = {cp for cp, category in ucd['categories'].items() if category not in EXCLUDED_CATEGORIES}
    sources: dict[tuple[int, ...], set[str]] = {}

    def add(item: tuple[int, ...], source: str) -> None:
        if len(item) == 1:
            singles.add(item[0])
        else:
            sources.setdefault(item, set()).add(source)

    for cps, status, _ in emoji:
        if status in RGI_STATUSES:
            add(cps, 'emoji-test')
    for pair in variation_sequences(files['emoji-variation-sequences.txt']):
        add(pair, 'emoji-variation-sequences')
    for cp in range(PRINTABLE_ASCII[0], PRINTABLE_ASCII[1] + 1):
        add((cp,), 'printable-ascii')
    named = []
    for pid, parts, derivation in named_phrases():
        literals = list(dict.fromkeys(tuple(ord(c) for c in t) for kind, t in parts if kind == 'cluster'))
        derived = derive(derivation, literals, ucd, emoji) if derivation else []
        for item in literals + derived:
            add(item, 'named:' + pid)
        named.append({'id': pid, 'phrase': ''.join(t for _, t in parts),
                      'clusters': [{'code_points': [hex_cp(cp) for cp in item]} for item in literals],
                      'derived': DERIVATIONS.get(derivation), 'derived_items': len(set(derived))})
    return singles, sources, named


def union(data: dict) -> set[tuple[int, ...]]:
    singles, sources, _ = union_parts(data)
    return {(cp,) for cp in singles} | set(sources)


def ranges(singles: set[int]) -> list[list[str]]:
    out: list[list[int]] = []
    for cp in sorted(singles):
        if out and out[-1][1] == cp - 1:
            out[-1][1] = cp
        else:
            out.append([cp, cp])
    return [[hex_cp(a), hex_cp(b)] for a, b in out]


def build(data: dict) -> dict:
    singles, sources, named = union_parts(data)
    single_ranges = ranges(singles)
    sequences = [{'code_points': [hex_cp(cp) for cp in item], 'sources': sorted(sources[item])}
                 for item in sorted(sources)]
    return {
        'schema_version': '1.0',
        'description': 'Terminal width corpus (CR-028 §4 rule 1), generated from the locked Unicode data by the '
                       'generator named in generator; items are raw code point sequences (UTF-8 derivable), never normalised, '
                       'and carry no width.',
        'generator': GENERATOR,
        'unicode_version': data['version'],
        'emoji_version': data['emoji_version'],
        'data': data['digests'],
        'rules': RULES,
        'counts': {'single_code_points': len(singles), 'single_code_point_ranges': len(single_ranges),
                   'sequences': len(sequences), 'items': len(singles) + len(sequences)},
        'named_clusters': named,
        'single_code_point_ranges': single_ranges,
        'sequences': sequences,
    }


def items(doc: dict) -> Counter:
    """Every item of a corpus document, expanded, with how often it occurs."""
    found: Counter = Counter()
    for first, last in doc['single_code_point_ranges']:
        for cp in range(parse_cp(first), parse_cp(last) + 1):
            found[(cp,)] += 1
    for sequence in doc['sequences']:
        found[tuple(parse_cp(x) for x in sequence['code_points'])] += 1
    return found


def compare(expected: set[tuple[int, ...]], doc: dict) -> dict[str, list[str]]:
    """Missing, extra and duplicate items of `doc` against the expected union, each sorted by code points."""
    found = items(doc)
    listed = lambda xs: [label(x) for x in sorted(xs)]
    return {'missing': listed(expected - set(found)), 'extra': listed(set(found) - expected),
            'duplicates': listed(x for x, n in found.items() if n > 1)}


LIST_KEYS = ('named_clusters', 'single_code_point_ranges', 'sequences')


def render(doc: dict) -> str:
    """Stable text of a corpus document: one list element per line in the long lists."""
    out = []
    for key, value in doc.items():
        if key in LIST_KEYS:
            body = ',\n'.join('    ' + json.dumps(v, ensure_ascii=False) for v in value)
            out.append(f'  {json.dumps(key)}: [\n{body}\n  ]')
        else:
            out.append(f'  {json.dumps(key)}: ' + json.dumps(value, ensure_ascii=False, indent=2).replace('\n', '\n  '))
    return '{\n' + ',\n'.join(out) + '\n}\n'


def corpus_entry(root: Path, text: str, count: int) -> dict:
    return {'path': CORPUS, 'generator': GENERATOR, 'sha256': hashlib.sha256(text.encode('utf-8')).hexdigest(),
            'generator_sha256': hashlib.sha256((root / GENERATOR).read_bytes()).hexdigest(), 'items': count}


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    parser.add_argument('--check', action='store_true', help='exit 1 unless the committed corpus and entry match')
    args = parser.parse_args(argv)
    try:
        data = locked_data(ROOT)
        doc = build(data)
    except DataError as e:
        print(f'gen_corpus: {e}', file=sys.stderr)
        return 1
    text = render(doc)
    manifest = load_manifest(ROOT)
    entry = corpus_entry(ROOT, text, doc['counts']['items'])
    if args.check:
        path = ROOT / CORPUS
        current = json.loads(path.read_text(encoding='utf-8')) if path.is_file() else {'single_code_point_ranges': [],
                                                                                       'sequences': []}
        diff = compare(union(data), current)
        problems = [f'{kind}: {len(xs)} ({", ".join(xs[:5])})' for kind, xs in diff.items() if xs]
        if not path.is_file() or path.read_text(encoding='utf-8') != text:
            problems.append(f'{CORPUS} differs from the generated text')
        if manifest.get('corpus') != entry:
            problems.append(f'{MANIFEST} corpus entry differs: {entry}')
        for p in problems:
            print(f'gen_corpus: {p}', file=sys.stderr)
        return 1 if problems else 0
    (ROOT / CORPUS).write_text(text, encoding='utf-8')
    manifest['corpus'] = entry
    (ROOT / MANIFEST).write_text(json.dumps(manifest, ensure_ascii=False, indent=2) + '\n', encoding='utf-8')
    print(f'wrote {CORPUS}: {doc["counts"]}')
    return 0


if __name__ == '__main__':
    sys.exit(main())
