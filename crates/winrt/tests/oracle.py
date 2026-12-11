"""Independent standard-library oracle for the portable data primitives."""
import json
import sys
import urllib.parse


def text(field):
    return bytes.fromhex(field).decode('utf-8')


for line in sys.stdin:
    kind, *args = line.rstrip('\n').split('\t')
    if kind == 'json':
        source, output = map(text, args)
        expected = json.loads(source)
        actual = json.loads(output)
        assert actual == expected, (source, actual, expected)
    elif kind == 'join':
        base, ref, output = map(text, args)
        assert output == urllib.parse.urljoin(base, ref), (base, ref, output)
    elif kind == 'form':
        source, *items = map(text, args)
        expected = urllib.parse.parse_qsl(source, keep_blank_values=True, errors='strict')
        actual = list(zip(items[::2], items[1::2]))
        assert actual == expected, (source, actual, expected)
    else:
        raise AssertionError(kind)
