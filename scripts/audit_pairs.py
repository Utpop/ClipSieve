import json
r = json.load(open('C:/cs-corpus/rep.json'))
names = {}
durs = {}
for g in r['groups']:
    for m in g['members']:
        fid = m['file_id']
        names[fid] = m['path'].split(chr(92))[-1]
        durs[fid] = m['duration_ms']
print('%-16s %-16s %-12s %8s %8s %8s %s' % ('A','B','kind','off','shared','clipdur','flag'))
for p in r['pairs']:
    a = names.get(p['a'], str(p['a']))
    b = names.get(p['b'], str(p['b']))
    shared = sum(s['end_ms'] - s['start_ms'] for s in p['segments'])
    ad = durs.get(p['a'], 0)
    bd = durs.get(p['b'], 0)
    clipdur = min(ad, bd) if ad and bd else 0
    flag = 'OVER' if shared > clipdur + 5000 else ''
    print('%-16s %-16s %-12s %8d %8d %8d %s' % (a, b, p['kind'], p['offset_ms'], shared, clipdur, flag))