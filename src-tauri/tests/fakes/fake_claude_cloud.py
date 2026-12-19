#!/usr/bin/python3
import sys, pathlib, subprocess, os
root=pathlib.Path(__file__).parent
a=sys.argv[1:]
git=lambda *args: subprocess.check_output(['git',*args],text=True).strip()
if a[:2]==['repo','clone']:
    git('clone','-q',str(root/'repo'),a[3])
    git('-C',a[3],'remote','set-url','origin','https://github.com/org/demo.git')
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
    print('{"ok":true,"session_id":"'+a[-1]+'"}')
elif '--cloud' in a:
    assert git('status','--porcelain')=='' and 'Council requires org/demo' in a[-1]
    assert 'private-file' not in os.listdir()
    sid='session_0000'+str(os.getpid())
    with open(root/'launches','a') as f: print(sid,file=f)
    if (root/'pause').exists():
        import time
        (root/'entered').touch()
        for _ in range(500):
            if (root/'release').exists(): break
            time.sleep(0.01)
        else: sys.exit('test did not release launch')
    print('View: https://claude.ai/code/'+sid)
    if (root/'fail-after-receipt').exists(): sys.exit(1)
else: sys.exit('unexpected command')
