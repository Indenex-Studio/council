#!/usr/bin/python3
import sys, pathlib, subprocess, os, json
root=pathlib.Path(__file__).parent
a=sys.argv[1:]
if '--cloud' in a and a[0]!='exec':
    assert '--model' not in a and '--effort' not in a
    if (root/'expected-folder').exists():
        assert os.environ.get('CLAUDE_CONFIG_DIR')==(root/'expected-folder').read_text()
probe = a in (['exec','--help'], ['exec','resume','--help'])
if not probe and a[:2]==['exec','resume']:
    with (root/'calls').open('a') as log:
        print(a[-1],file=log)
# "issues.json": the repository's issues, as `gh issue view` gives them.
if a[:2] in (['issue','list'],['issue','view']) and (root/'issues.json').exists():
    issues = json.loads((root/'issues.json').read_text())
    if a[1]=='view':
        found = [i for i in issues if str(i['number'])==a[2]]
        print(json.dumps(found[0])) if found else sys.exit('issue not found')
    else:
        want = a[a.index('--state')+1]
        found = [i for i in issues if want=='all' or i['state']=='OPEN']
        if '--label' in a: found = [i for i in found if a[a.index('--label')+1] in [l['name'] for l in i['labels']]]
        found.sort(key=lambda i: -i['number'])
        print(json.dumps(found[:int(a[a.index('--limit')+1])]))
    sys.exit(0)
if a[0]=='issue' or a[:2]==['label','create']:
    with (root/'writes').open('a') as log:
        print(' '.join(a[:2]),a[a.index('--repo')+1],file=log)
    if '--body' in a:
        with (root/'bodies').open('a') as log: print(a[a.index('--body')+1],file=log)
# Pause help separately from a prompt that has reached the transport.
phase = ' '.join(a if probe else a[:2])
if (root/'pause').is_file() and (root/'pause').read_text() == phase:
    import time
    (root/'waiting').touch()
    for _ in range(1000):
        if (root/'release').exists():
            break
        time.sleep(.01)
    else:
        sys.exit('test barrier timed out')
if probe:
    with (root/'probes').open('a') as log:
        print(phase,file=log)
    print('--cloud --json')
    sys.exit(0)
git=lambda *args: subprocess.check_output(['git',*args],text=True).strip()
# "transfer" holds the old and new names. "reassigned" means someone else now owns the
# old name. "mismatch" means the new name does not lead to the transferred repository.
transferred = (root/'transfer').exists()
configured, canonical = (root/'transfer').read_text().split() if transferred else ('org/demo',)*2
owner = canonical.split('/')[0]
# "visibility" holds what GitHub calls the repository, if it isn't private.
visibility = (root/'visibility').read_text() if (root/'visibility').exists() else 'private'
# "size" holds the repository's size on GitHub, in KB.
size = int((root/'size').read_text()) if (root/'size').exists() else 1
repo = dict(id=123, size=size, full_name=canonical, owner=dict(login=owner), private=visibility!='public', visibility=visibility)
url = f'https://github.com/{canonical}/pull/7'
# "uses-cleared": the repository merges by the `cleared` label. "labels" holds the pull request's.
labels = lambda: [dict(name=l) for l in (root/'labels').read_text().split()] if (root/'labels').exists() else []
if a[:2]==['exec','resume']:
    assert a[-2]=='cloud-thread-1'
    assert '-m' not in a and '--model' not in a
    if a[-1]=='busy':
        sys.exit('Error: remote thread already has an active turn')
    print('{"type":"thread.started","thread_id":"cloud-thread-1"}')
    if a[-1]=='drop':
        sys.exit('Error: app-server stream disconnected: Cloud stream ended. Reopen the conversation to reconnect.')
    print('{"type":"turn.completed","usage":{}}')
elif a[:2]==['exec','--cloud']:
    assert a[:5]==['exec','--cloud','--json','--env','frozen']
    model = (root/'expected-model').read_text() if (root/'expected-model').exists() else None
    assert a[5:-1] == (['-m',model] if model else []) and 'Do the thing' in a[-1]
    with (root/'launches').open('a') as log: print('cloud-thread-1',file=log)
    print(json.dumps(dict(type='thread.started',thread_id='cloud-thread-1',model=model)))
    print('{"type":"turn.completed","usage":{}}')
elif a[:2]==['repo','clone'] and (root/'slow-clones').exists() and int((root/'slow-clones').read_text()):
    # A download that runs out of time leaves a partial checkout behind.
    (root/'slow-clones').write_text(str(int((root/'slow-clones').read_text())-1))
    (pathlib.Path(a[3])/'partial').write_text('x')
    sys.exit('gh took too long')
elif a[:2]==['repo','clone']:
    assert a[4]=='--'
    if (root/'no-filter').exists() and '--sparse' in a: sys.exit('error: unknown option `filter')
    origin = (root/'repo').as_uri()
    git('-C',str(root/'repo'),'config','uploadpack.allowFilter','true')
    git('clone','-q',*a[5:],origin,a[3])
    git('-C',a[3],'remote','set-url','origin','https://github.com/org/demo.git')
    # "main-moves": during this many downloads, something is merged to main.
    moves = int((root/'main-moves').read_text()) if (root/'main-moves').exists() else 0
    if moves:
        (root/'main-moves').write_text(str(moves-1))
        git('-C',str(root/'repo'),'-c','user.name=t','-c','user.email=t@t','commit','-q','--allow-empty','-m','merged meanwhile')
elif a[0]=='issue' or a[:2]==['label','create']:
    pass
elif a[:2]==['label','list']:
    if (root/'race').read_text()=='before':
        (root/'head').write_text('b'*40)
    if (root/'reassign-at-labels').exists():
        (root/'reassigned').touch()
    known = [] if (root/'no-labels').exists() else ['lane: claude','lane: codex']
    if (root/'uses-cleared').exists(): known.append('cleared')
    print(json.dumps([dict(name=n) for n in known]))
elif a[:2]==['pr','create']:
    assert '--draft' in a
    assert a[a.index('--label')+1]=='lane: '+a[a.index('--head')+1].split('/')[0]
    assert a[a.index('--repo')+1]==canonical
    assert a[a.index('--base')+1]=='main'
    with (root/'creates').open('a') as log: print(canonical,file=log)
    (root/'created').write_text(a[a.index('--head')+1])
    if (root/'lose-create').exists(): sys.exit('lost create response')
    if (root/'race').read_text()=='during':
        (root/'head').write_text('b'*40)
    print(url)
elif a[:2]==['pr','list']:
    assert a[2:6]==['--repo',canonical,'--state','open']
    print(json.dumps([dict(url=url,labels=labels(),headRefOid=(root/'head').read_text())] if (root/'created').exists() and not (root/'merged').exists() else []))
elif a[:2]==['pr','ready']:
    assert a[2:]==[url]
    (root/'readied').touch()
# "robot" is the script of the repository's merge robot. "pushed" says when the head was pushed, by GitHub's log.
elif a[0]=='api' and a[1]==f'repos/{canonical}/actions/workflows?per_page=100':
    if (root/'fail-robot').exists(): sys.exit('error connecting to api.github.com')
    print(json.dumps(dict(workflows=[dict(id=5,state='active',path='.github/workflows/auto-merge.yml')] if (root/'robot').exists() else [])))
elif a[0]=='api' and a[1].startswith(f'repos/{canonical}/contents/'):
    assert a[2:]==['--method','GET','-H','Accept: application/vnd.github.raw+json']
    print((root/'robot').read_text() if a[1].endswith('/tools/ci/auto-merge.sh') else 'run: bash tools/ci/auto-merge.sh')
elif a[0]=='api' and a[1]==f'repos/{canonical}/activity':
    assert a[2:4]==['--method','GET'] and 'ref=refs/heads/'+(root/'created').read_text() in a
    print(json.dumps([dict(after=(root/'head').read_text(),timestamp=(root/'pushed').read_text())] if (root/'pushed').exists() else []))
elif a[0]=='api' and a[1]==f'repos/{canonical}/issues/7/events?per_page=100':
    assert a[2:5]==['--method','GET','--paginate']
    print('0\n'+('1' if (root/'redrafted').exists() else '0'))
elif a[0]=='api' and a[1].startswith(f'repos/{canonical}/issues/7/labels'):
    with (root/'label-writes').open('a') as log: print(a[3],(root/'head').read_text(),file=log)
    if a[3]=='DELETE':
        assert a[1].endswith('/labels/cleared') and len(a)==4
        if (root/'keep-label').exists(): sys.exit('no permission')
        if (root/'labels').exists(): (root/'labels').unlink()
        else: sys.exit('gh: Label does not exist (HTTP 404)')
    else:
        assert a[2:]==['--method','POST','-f','labels[]=cleared'] and (root/'uses-cleared').exists()
        (root/'labels').write_text('cleared')
        if (root/'push-at-label').exists(): (root/'head').write_text('b'*40)
        if (root/'lose-label').exists(): sys.exit('gh took too long')
elif a[:2]==['pr','view'] and (root/'fail-views').exists() and int((root/'fail-views').read_text()):
    (root/'fail-views').write_text(str(int((root/'fail-views').read_text())-1))
    sys.exit('error connecting to api.github.com')
elif a[:2]==['pr','view']:
    assert a[2]==url
    print(json.dumps(dict(url=a[2], state='MERGED' if (root/'merged').exists() else 'OPEN', isDraft=(root/'race').read_text()!='ready' and (not (root/'readied').exists() or (root/'redrafted').exists()),
        labels=labels(),
        isCrossRepository=False, headRefName=(root/'created').read_text(), baseRefName='main',
        headRefOid=(root/'head').read_text())))
    if (root/'race').read_text()=='after-view':
        (root/'head').write_text('b'*40)
elif a[:2] in (['api','repos/'+configured], ['api','repos/'+canonical]):
    assert a[2:]==['--method','GET']
    name = a[1][len('repos/'):]
    if name==configured and (root/'reassigned').exists():
        repo = dict(id=999, full_name=name, owner=dict(login=name.split('/')[0]))
    elif name==canonical and (root/'mismatch').exists():
        repo = dict(repo, id=124)
    print(json.dumps(repo))
elif a[:2]==['api','graphql']:
    # T252's proof: the old name follows the rename, the new one must resolve directly.
    assert a[2:5]==['--hostname','github.com','-f'] and 'databaseId' in a[5]
    v = dict(x.split('=',1) for x in a[7::2])
    assert (f"{v['old']}/{v['name']}", f"{v['new']}/{v['name']}")==(configured,canonical)
    node = lambda i,name: dict(id=f'R_{i}',databaseId=i,nameWithOwner=name,isFork=False)
    old = node(999,configured) if (root/'reassigned').exists() else node(123,canonical)
    # "rest-mismatch" keeps the proof consistent but disagrees with the REST identity.
    new = node(124 if (root/'mismatch').exists() else 123,canonical)
    if (root/'rest-mismatch').exists():
        old = new = node(124,canonical)
    print(json.dumps(dict(data=dict(original=old,current=new))))
elif a[:2]==['api','user']:
    assert a[2:]==['--method','GET','--jq','.id']
    print(42)
elif a[:2]==['api',f'repos/{canonical}/pulls'] and 'state=all' in a:
    known = (root/'other-pr').exists() or (root/'created').exists()
    print(json.dumps([dict(html_url=url,state='closed' if (root/'other-pr').exists() else 'open',merged_at=None,head=dict(sha=(root/'head').read_text()))] if known else []))
elif a[:2]==['api',f'repos/{canonical}/pulls']:
    assert a[2:7]==['--method','GET','-f','state=open','-f']
    assert a[8:]==['-f','per_page=2']
    (root/'queried').write_text(a[7])
    if not a[7].startswith(f'head={owner}:'):
        sys.exit('wrong head owner')
    elif (root/'open-prs').exists():
        print((root/'open-prs').read_text())
    elif (root/'created').exists():
        pr=dict(number=7,html_url=url,state='open',user=dict(id=42),labels=labels(),
            draft=(root/'race').read_text()!='ready',
            head=dict(repo=repo,ref=(root/'created').read_text(),sha=(root/'head').read_text()),
            base=dict(repo=repo,ref='main'))
        if (root/'race').read_text()=='duplicate':
            other = dict(pr,number=8,html_url=f'https://github.com/{canonical}/pull/8',
                         base=dict(repo=repo,ref='release'))
            print(json.dumps([pr,other]))
        else:
            print(json.dumps([pr]))
    else:
        print('[]')
elif a[0]=='api':
    assert a[1].startswith((f'repos/{configured}/', f'repos/{canonical}/'))
    # A worker's check-ins and turn reports: "report" and "turns" hold the message of the newest one,
    # each on a branch of its own.
    import hashlib
    def newest(f): return hashlib.sha1(f.name.encode()+f.read_bytes()).hexdigest()
    if '/branches/council-status-' in a[1] or '/refs/heads/council-status-' in a[1]:
        f=root/('turns' if a[1].endswith('-turns') else 'report')
        if not f.exists(): sys.exit('Branch not found')
        if '/branches/' in a[1]: print(newest(f))
        else:
            assert a[2:]==['--method','DELETE']
            f.unlink()
        sys.exit(0)
    for f in (root/'report', root/'turns'):
        if '/commits/' in a[1] and f.exists() and a[1].endswith(newest(f)):
            print(f.read_text())
            sys.exit(0)
    if a[1].endswith('/branches/main'): print(git('-C',str(root/'repo'),'rev-parse','HEAD'))
    # The files a branch changed, one per line in "files".
    elif '/compare/' in a[1] and a[-1].startswith('.files[]'):
        print((root/'files').read_text() if (root/'files').exists() else '')
    elif '/compare/' in a[1] and (root/'branches').is_dir(): print('ahead' if '.status' in a else 1)
    elif '/compare/' in a[1]: print((root/'comparison').read_text())
    elif '/commits/' in a[1] and (root/'messages'/a[1].split('/')[-1]).exists():
        print((root/'messages'/a[1].split('/')[-1]).read_text())
    elif '/commits/' in a[1]: print((root/'message').read_text() if (root/'message').exists() else 'checkpoint')
    # With "branches" (branch name, "/" as "+"), each branch has its own head instead of one for all.
    elif (root/'branches').is_dir():
        branch = a[1].split('/branches/')[1].replace('%2F','/').replace('/','+')
        if not (root/'branches'/branch).exists(): sys.exit('Branch not found')
        print((root/'branches'/branch).read_text())
    elif (root/'head').exists():
        print((root/'head').read_text())
        # A push that lands right after this read.
        if (root/'next-head').exists(): (root/'next-head').replace(root/'head')
    else: sys.exit('Branch not found')
elif a==['--help']: print('--cloud [description|session_id|url] --print --strict-mcp-config --setting-sources --output-format')
elif a[0]=='auth': print('{"loggedIn":true,"authMethod":"claude.ai"}')
elif '--cloud' in a and '-p' in a:
    assert a[-1] in (root/'launches').read_text().splitlines()
    if (root/'lose-followup').exists():
        with (root/'attempts').open('a') as log: print(a[-1], file=log)
        sys.exit('lost follow-up response')
    with (root/'followups').open('a') as log: print(a[a.index('-p')+1], file=log)
    print('{"ok":true,"session_id":"'+a[-1]+'"}')
elif '--cloud' in a:
    light = subprocess.run(['git','config','--bool','core.sparseCheckout'],capture_output=True,text=True).stdout.strip()=='true'
    with open(root/'checkouts-asked','a') as f: print('light' if light else 'whole',file=f)
    # "refuse-light": what Claude prints when it turns down a checkout that lacks files. May be nothing.
    if light and (root/'refuse-light').exists():
        # "made-anyway": there is a session all the same.
        if (root/'made-anyway').exists():
            with open(root/'launches','a') as f: print('session_unnamed1',file=f)
        print((root/'refuse-light').read_text(), end='', flush=True)
        sys.exit(int((root/'refuse-exit').read_text()) if (root/'refuse-exit').exists() else 1)
    assert git('status','--porcelain')=='' and 'Council requires org/demo' in a[-1]
    assert 'private-file' not in os.listdir()
    # The files of the launcher checkout, and how many of the repository's it didn't download.
    here = git('ls-files','-t').splitlines()
    missing = git('rev-list','--objects','--missing=print','HEAD').splitlines()
    (root/'checkout').write_text(json.dumps(dict(files=[l[2:] for l in here if l[0]=='H'], missing=sum(l[0]=='?' for l in missing))))
    with open(root/'launch-paths','a') as f: print(os.getcwd(),file=f)
    # Pad the PID: a short one (after PID wraparound) would make an ID too short for valid_id.
    sid=f'session_{os.getpid():08d}'
    with open(root/'launches','a') as f: print(sid,file=f)
    with open(root/'briefs','a') as f: print(a[-1],file=f)
    # As Claude Code prints it: cursor moves stand where the spaces were.
    refused=root/'refuse-accounts'
    if refused.exists() and os.environ.get('CLAUDE_CONFIG_DIR','default').split('/')[-1] in refused.read_text().split():
        print('Error:Cloudsessioncreatefailed:Requestfailedwithstatuscode403', flush=True); sys.exit(1)
    if (root/'refuse-launch').exists(): sys.exit('Your organization does not allow cloud sessions')
    if (root/'pause').exists():
        import time
        (root/'entered').touch()
        for _ in range(500):
            if (root/'release').exists(): break
            time.sleep(0.01)
        else: sys.exit('test did not release launch')
    print('Created cloud session: Council task')
    print('View: https://claude.ai/code/'+sid)
    print('Resume with: claude --teleport '+sid, flush=True)
    if (root/'trust-prompt').exists():
        print('Do you trust this folder?')
    if (root/'split').exists():
        import time
        time.sleep(0.85)
        print('View: https://claude.ai/code/cse_conflict123', flush=True)
    if (root/'fail-after-receipt').exists(): sys.exit(1)
else: sys.exit('unexpected command')
