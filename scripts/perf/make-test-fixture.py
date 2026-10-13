"""Write reproducible SYNTHETIC parser fixtures; never hardware acceptance evidence."""
import argparse
import importlib.util
from pathlib import Path

spec = importlib.util.spec_from_file_location('evidence_tests', Path(__file__).with_name('test-analyze-presentmon.py'))
fixtures = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixtures)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('directory', type=Path)
    parser.add_argument('--case', choices=('good', 'missed', 'stale', 'missing'), required=True)
    args = parser.parse_args()
    if args.directory.exists() and any(args.directory.iterdir()):
        parser.error('Use a new or empty directory; evidence is never overwritten.')
    args.directory.mkdir(parents=True, exist_ok=True)
    fixture = fixtures.EvidenceTests()
    fixture.setUp()
    fixture.metadata['synthetic_fixture'] = True
    fixture.metadata['scenario'] = 'SYNTHETIC-' + args.case
    if args.case == 'missed':
        for index in (100, 101):
            fixture.rows[index]['DisplayLatency'] = str((103 - index) * 1000 / 60)
    elif args.case == 'stale':
        fixture.events[1]['visible_state']['scroll'] = 'view-0'
    elif args.case == 'missing':
        for row in fixture.rows:
            del row['DisplayLatency']
    fixture.write_capture(args.directory)
    print(f'SYNTHETIC {args.case} fixture written to {args.directory}; this is parser evidence only.')


if __name__ == '__main__':
    main()
