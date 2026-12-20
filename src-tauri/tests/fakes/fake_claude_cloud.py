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
if a[0]=='issue' or a[:2]==['label','create']:
    with (root/'writes').open('a') as log:
        print(' '.join(a[:2]),a[a.index('--repo')+1],file=log)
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
elif a[:2]==['repo','clone']:
    git('clone','-q',str(root/'repo'),a[3])
    git('-C',a[3],'remote','set-url','origin','https://github.com/org/demo.git')
elif a[0]=='issue' or a[:2]==['label','create']:
    pass
elif a[:2]==['label','list']:
    if (root/'race').read_text()=='before':
        (root/'head').write_text('b'*40)
    print('[{"name":"lane: claude"},{"name":"lane: codex"}]')
elif a[:2]==['pr','create']:
    assert '--draft' in a
    assert a[a.index('--label')+1]=='lane: '+a[a.index('--head')+1].split('/')[0]
    assert a[a.index('--repo')+1]=='org/demo'
    assert a[a.index('--base')+1]=='main'
    (root/'created').write_text(a[a.index('--head')+1])
    if (root/'race').read_text()=='during':
        (root/'head').write_text('b'*40)
    print('https://github.com/org/demo/pull/7')
elif a[:2]==['pr','view']:
    assert a[2]=='https://github.com/org/demo/pull/7'
    print(json.dumps(dict(url=a[2], state='OPEN', isDraft=(root/'race').read_text()!='ready',
        isCrossRepository=False, headRefName=(root/'created').read_text(), baseRefName='main',
        headRefOid=(root/'head').read_text())))
    if (root/'race').read_text()=='after-view':
        (root/'head').write_text('b'*40)
elif a[:2]==['api','repos/org/demo/pulls']:
    assert a[2:7]==['--method','GET','-f','state=open','-f']
    assert a[7].startswith('head=org:') and a[8:]==['-f','per_page=2']
    (root/'queried').write_text(a[7])
    if (root/'open-prs').exists():
        print((root/'open-prs').read_text())
    elif (root/'created').exists():
        repo=dict(full_name='org/demo')
        print(json.dumps([dict(html_url='https://github.com/org/demo/pull/7',state='open',
            draft=(root/'race').read_text()!='ready',head=dict(repo=repo,ref=(root/'created').read_text()),
            base=dict(repo=repo,ref='main'))]))
    else:
        print('[]')
elif a[0]=='api':
    assert a[1].startswith('repos/org/demo/')
    if a[1].endswith('/branches/main'): print(git('-C',str(root/'repo'),'rev-parse','HEAD'))
    elif '/compare/' in a[1]: print((root/'comparison').read_text())
    elif (root/'head').exists(): print((root/'head').read_text())
    else: sys.exit('Branch not found')
elif a==['--help']: print('--cloud [description|session_id|url] --print --strict-mcp-config --setting-sources --output-format')
elif a[0]=='auth': print('{"loggedIn":true,"authMethod":"claude.ai"}')
elif '--cloud' in a and '-p' in a:
    assert a[-1] in (root/'launches').read_text().splitlines()
    if (root/'lose-followup').exists():
        with (root/'attempts').open('a') as log: print(a[-1], file=log)
        sys.exit('lost follow-up response')
    print('{"ok":true,"session_id":"'+a[-1]+'"}')
elif '--cloud' in a:
    assert git('status','--porcelain')=='' and 'Council requires org/demo' in a[-1]
    assert 'private-file' not in os.listdir()
    with open(root/'launch-paths','a') as f: print(os.getcwd(),file=f)
    sid='session_0000'+str(os.getpid())
    with open(root/'launches','a') as f: print(sid,file=f)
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
