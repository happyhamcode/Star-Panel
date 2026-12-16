#!/usr/bin/env python3
"""Put the map's data (data/map-data.json) into the map page, for when the page is opened on its own.

    python3 -I tools/build_map.py ["<SCFORGE Data>/harvestables_report/harvestable_map.html"]

data/map-data.json is the one source for what the map and the window show: edit that, then run this.
Star-Panel hands the page the newest data it has (src/resources.rs), so a data update changes the map
without a new page. The package and install scripts run this, so the copy in the page is never old.
"""
import json, os, re, sys

here = os.path.join(os.path.dirname(os.path.abspath(__file__)), '..')
own = os.path.join(here, 'map', 'harvestable_map.html')   # in the published source
path = sys.argv[1] if len(sys.argv) > 1 else own if os.path.exists(own) else os.path.join(here, '..', 'harvestables_report', 'harvestable_map.html')
d = json.load(open(os.path.join(here, 'data', 'map-data.json'), encoding='utf-8'))
for k in ('systems', 'resources', 'groups', 'hidden', 'services'):
    if not d.get(k):
        sys.exit(f'map-data.json has no {k}')
text = json.dumps(d, ensure_ascii=False, separators=(',', ':')).replace('</', '<\\/')
page = open(path, encoding='utf-8', newline='').read()
new, n = re.subn(r'(?m)^(    const MAP_DATA = window\.STAR_PANEL_MAP_DATA \|\| )\{.*\};$', lambda m: m[1] + text + ';', page)
if n != 1:
    sys.exit(f'{path}: expected one place for the data, found {n}')
if new != page:
    with open(path + '.tmp', 'w', encoding='utf-8', newline='') as f:
        f.write(new)
    os.replace(path + '.tmp', path)
print('map page: ' + ('data renewed' if new != page else 'data already current'))
