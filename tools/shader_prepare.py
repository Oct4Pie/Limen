"""Curator recorder and replayer. The source state is never booted or changed.

One disposable APFS clone, one VM, no input injection or account actions.
``prepare`` records games: those that need a launcher, sign-in or confirmation
remain skipped, a batch can be resumed, and only closed captures with a stable
Steam build are accepted. ``replay`` compiles an existing recording (a merged
master or a seed from an older build) without starting the game.
"""
from pathlib import Path
import hashlib
import json
import os
import re
import shlex
import shutil
import signal
import subprocess
import time
import datetime
import contextlib

ROOT=Path(__file__).resolve().parents[1]
GUEST_HOST="127.0.0.1"  # the guest SSH port is forwarded on loopback only
RPC="""import json,socket,sys
s=socket.socket(socket.AF_UNIX);s.settimeout(10);s.connect('/run/user/1000/limen-windows.sock');s.sendall((sys.argv[1]+'\\n').encode());print(s.recv(1048576).decode())
"""

def privacy_version():
    """The app re-asks when a saved answer names another notice version."""
    source=(ROOT/'crates/limen-app/src/telemetry.rs').read_text()
    return int(re.search(r'pub const PRIVACY_VERSION: u32 = ([0-9]+);',source)[1])

def vms():
    result=subprocess.run(['pgrep','-fl','limen-vmm hvf-boot'],capture_output=True,text=True)
    return result.stdout.strip()

def preflight(source,output):
    if vms():raise ValueError('a VM is running; the source has not been inspected or cloned')
    if not source.is_absolute() or not (source/'machines/default/runtime.ext4').is_file():raise ValueError('source is not a games application-support root')
    if source==output or source in output.parents or output in source.parents:raise ValueError('source and output must be separate')
    if ROOT/'build/results' not in output.parents:raise ValueError('curator output must be under build/results')
    if shutil.disk_usage('/System/Volumes/Data').free<100*1024**3:raise ValueError('less than 100 GiB free; no clone or VM started')

def check_clone_disk(state,app,log):
    """A copied active-session marker isn't a failed filesystem check.

    Only the disposable clone is changed, and only after offline fsck exit 0.
    Failed checks keep their marker and clone for inspection.
    """
    if vms():raise ValueError('a VM started; clone disk has not been inspected')
    with log.open('wb') as check:
        subprocess.run([str(app/'Contents/Resources/ext4-tools/bin/e2fsck'),'-fn',str(state/'machines/default/runtime.ext4')],stdout=check,stderr=check,check=True)
    marker=state/'machines/default/runtime.ext4.limen-unclean'
    if marker.is_symlink():raise ValueError('unsafe clone session marker')
    if marker.exists():
        marker.unlink()
        (log.parent/'clone-adjustments.json').write_text(json.dumps(dict(copied_session_marker_removed=True,reason='offline read-only fsck exit 0; source marker untouched'))+'\n')

ROUTES={'DXVK':'dxvk-kosmickrisp','vkd3d':'vkd3d-proton-kosmickrisp','Source2':'venus-kosmickrisp','Quantic Dream Engine':'venus-kosmickrisp'}
SSH_OPTIONS=['-o','IdentitiesOnly=yes','-o','StrictHostKeyChecking=no','-o','UserKnownHostsFile=/dev/null']


def warm_script(folder,appid):
    """Real guest replay with the packaged policy and isolated host converter
    and Metal workers; recordings never execute on the Mac."""
    return """import os,runpy,subprocess,sys,tempfile
from pathlib import Path
m=runpy.run_path('/usr/local/bin/limen-shader-cache');e=dict(os.environ,LIMEN_STEAM_TOOL_ROOT='/opt/limen/steam-compat',LIMEN_SHADER_PRECOMPILE='off',LIMEN_FOSSILIZE_PREWARM='1',VN_LIMEN_PIPELINE_CREATE='sync',LIMEN_FOSSILIZE_DEVICE_PROFILE=FOLDER+'/profile.json');m['clear_device_capture'](e)
with tempfile.NamedTemporaryFile() as log:
 result=subprocess.run([sys.executable,'-I','/opt/limen/steam-compat/limen-steam-policy','replay',APP,str(m['exact_replayer'](e)),FOLDER+'/recording.foz'],env=e,stdout=log,stderr=subprocess.STDOUT)
 log.flush()
 verifier=runpy.run_path('/usr/local/bin/limen-prepared-shaders')
 verified=result.returncode==0 and verifier['replay_complete'](Path(log.name),Path(FOLDER)/'recording.foz')
 log.seek(0);print(log.read(16*1024*1024).decode(errors='replace'))
 print('LIMEN_CURATOR_REPLAY_VERIFIED:'+str(verified).lower())
""".replace('FOLDER',repr(folder)).replace('APP',repr(str(appid)))


def inputs(app,package,components):
    """The runtime package must be the app's signed requirement. Keys name the
    app's shader runtime identity per route (tools/shader_runtime.py); pins
    that still carry runtime_sha256 must name the same package."""
    import shader_packages as packages
    import shader_runtime
    requirement=json.loads((app/'Contents/Resources/config/runtime-requirement.json').read_bytes())
    runtime=requirement['package_sha256']
    if packages.digest(package)!=runtime:raise ValueError('runtime package differs from the signed app requirement')
    pins=packages.strict_json(components.read_bytes())
    if pins.get('runtime_sha256',runtime)!=runtime:raise ValueError('curator component pins differ from runtime')
    pins=dict(pins,runtime_sha256=runtime,shader_runtime=shader_runtime.from_app(app)['routes'])
    return runtime,pins


class Session:
    """A booted disposable clone: SSH helpers and the clone's paths."""
    def __init__(self,state,key):
        self.state=state;self.key=key
        self.ssh=['ssh','-p','38722','-i',str(key),*SSH_OPTIONS,'-o','ConnectTimeout=5','limen@127.0.0.1']
    def shell(self,script,timeout=30):
        return subprocess.run(self.ssh+['python3'],input=script,text=True,capture_output=True,check=True,timeout=timeout).stdout
    def rpc(self,value):
        if value.get('action')=='launch-steam':value['request_id']=int(time.time()*1000000)
        command=shlex.join(['python3','-c',RPC,json.dumps(value)])
        return json.loads(subprocess.check_output(self.ssh+[command],stderr=subprocess.DEVNULL,text=True,timeout=20))
    def copy(self,source,target):
        subprocess.run(['scp','-q','-P','38722','-i',str(self.key),*SSH_OPTIONS,source,target],check=True,timeout=600)
    def build(self,appid):
        """The installed Steam build, or None when the game isn't installed."""
        return json.loads(self.shell("from pathlib import Path\nimport json,re\np=Path.home()/'.local/share/Steam/steamapps/appmanifest_%d.acf'\nt=p.read_text() if p.is_file() else ''\nm=re.search(r'\\\"buildid\\\"\\s+\\\"([0-9]+)\\\"',t,re.I)\nprint(json.dumps(m[1] if m else None))\n"%appid))
    def collect_air(self,profile,target):
        """The replayed program's AIR cache, chosen by its name like the app does."""
        import shader_packages as packages
        name=packages.strict_json(profile.read_bytes())['application']['name']
        namespace=14695981039346656037
        for c in name.encode():namespace=((namespace^c)*1099511628211)&0xffffffffffffffff
        candidates=list((self.state/'machines/default/shader-caches/mesa').glob('app-%016x*'%namespace))
        if not candidates:raise ValueError('real replay produced no AIR cache')
        air=max(candidates,key=lambda p:sum(f.stat().st_size for f in p.rglob('*') if f.is_file()))
        shutil.copytree(air/'mesa_shader_cache',target/'air/mesa_shader_cache')


@contextlib.contextmanager
def session(source,app,package,runtime,target):
    """Clone, check and boot; always shut down normally, check the clone disk
    and delete it. A failed shutdown or check keeps the clone for review."""
    if vms():raise ValueError('another VM started; batch stopped before cloning')
    state=target/'app-state'
    if state.exists():raise ValueError('an unfinished clone needs review before resuming')
    retention=ROOT/'build/results/retention.json'
    kept=json.loads(retention.read_bytes()) if retention.exists() else {'keep':[]}
    claim_name=str(state.relative_to(ROOT/'build/results'))
    kept['keep']=[r for r in kept['keep'] if r['path']!=claim_name]+[dict(path=claim_name,until=(datetime.date.today()+datetime.timedelta(days=7)).isoformat(),reason='Unfinished curator clone; inspect failed shutdown/fsck before deleting. Successful batches delete it.')]
    retention.write_text(json.dumps(kept,indent=2)+'\n')
    subprocess.run(['/bin/cp','-cR',str(source),str(state)],check=True)
    # A clone is disposable even if its source is the protected play base.
    (state/'.limen-personal-state').unlink(missing_ok=True)
    import tomllib
    if tomllib.loads((state/'preferences.toml').read_text()).get('vm',{}).get('shared_folders'):raise ValueError('remove custom shared folders in a separate curator source first; no VM started')
    check_clone_disk(state,app,target/'before-fsck.log')
    # Package only the AIR this replay compiles: a played source's cache holds
    # every earlier session's entries, often tens of thousands, whose manifest
    # exceeds the signed 2 MiB bound.
    shutil.rmtree(state/'machines/default/shader-caches/mesa',ignore_errors=True)
    # Replay like a new player: the source's Metal caches hold KK's observed
    # MSC emulation records (0171), and that mask is in every AIR key. A
    # player's first replay has no record, so seeded AIR would never match.
    shutil.rmtree(state/'machines/default/shader-caches/metal',ignore_errors=True)
    # Sharing choices are deliberately not inherited into a curator run, and
    # both are explicit No answers so the app asks nothing unattended.
    now=int(time.time());version=privacy_version()
    (state/'telemetry-consent.json').write_text(json.dumps(dict(schema_version=1,privacy_version=version,choice='declined',decided_unix_seconds=now)))
    (state/'shader-preferences.json').write_text(json.dumps(dict(privacy_version=version,download=False,share_default=False,share_decided=True,sharing={})))
    (state/'.limen-no-uploads').touch()
    cached=state/'cache/runtime-downloads';cached.mkdir(parents=True,exist_ok=True)
    subprocess.run(['/bin/cp','-c',str(package),str(cached/('LimenRuntime-5-'+runtime[:16]+'.tar.zst'))],check=True)
    key=state/'DeveloperAccess/id_ed25519'
    if not key.is_file():raise ValueError('source needs developer SSH configured; no sign-in or key setup is automated')
    current=Session(state,key)
    disk=str(state/'machines/default/runtime.ext4')
    log=(target/'app.log').open('wb')
    child=subprocess.Popen([str(app/'Contents/MacOS/Limen'),'--application-support-root',str(state)],stdout=log,stderr=log,env={k:v for k,v in os.environ.items() if k!='DISPLAY'})
    try:
        deadline=time.monotonic()+600
        while time.monotonic()<deadline:
            try:
                if current.rpc({'action':'list'}).get('steam_launch_supported'):break
            except (OSError,ValueError,subprocess.SubprocessError):pass
            if child.poll() is not None:raise ValueError('curator app exited during setup')
            time.sleep(2)
        else:raise ValueError('curator Steam readiness timed out')
        yield current
    finally:
        # TERM requests the VMM's normal guest shutdown. Never escalate to
        # SIGKILL or repair a disk; leave a failed shutdown for review.
        owned=[line for line in vms().splitlines() if disk in line]
        if owned:os.kill(int(owned[0].split()[0]),signal.SIGTERM)
        deadline=time.monotonic()+120
        while any(disk in line for line in vms().splitlines()) and time.monotonic()<deadline:time.sleep(1)
        if any(disk in line for line in vms().splitlines()):raise ValueError('owned VM did not shut down; clone retained, batch stopped')
        # AppKit normal termination, no accessibility or app launch query.
        subprocess.run(['swift','-e','import AppKit; if let a=NSRunningApplication(processIdentifier: '+str(child.pid)+') { _=a.terminate() }'],check=True,capture_output=True)
        try:child.wait(timeout=30)
        except subprocess.TimeoutExpired:raise ValueError('curator app did not exit; clone retained')
        log.close()
        with (target/'after-fsck.log').open('wb') as check:
            subprocess.run([str(app/'Contents/Resources/ext4-tools/bin/e2fsck'),'-fn',disk],stdout=check,stderr=check,check=True)
        shutil.rmtree(state)
        kept=json.loads(retention.read_bytes());kept['keep']=[r for r in kept['keep'] if r['path']!=claim_name];retention.write_text(json.dumps(kept,indent=2)+'\n')


def identity(pins,appid,build,engine,profile,legacy=False):
    """The package key. runtime_sha256 is the route's shader runtime identity;
    ``legacy`` keys it on the whole runtime package for apps before that."""
    import shader_packages as packages
    route=ROUTES[engine]
    key={k:v for k,v in pins.items() if k not in ('translator_revisions','shader_runtime')}
    if not legacy:key['runtime_sha256']=pins['shader_runtime'][route]
    key.update(steam_app_id=appid,build_id=build,route=route,translator_revision=pins['translator_revisions'][route],device_profile_sha256=packages.digest(profile))
    return key


def guest_replay(current,appid,folder,target):
    transcript=current.shell(warm_script(folder,appid),3600)
    (target/'replay.log').write_text(transcript)
    if not transcript.rstrip().endswith('LIMEN_CURATOR_REPLAY_VERIFIED:true'):
        raise ValueError('native replay skipped or failed recorded pipelines; see replay.log')


def prepare(games,source,app,package,components,output,seconds=180,resume=False):
    import shader_packages as packages
    source=source.resolve();output=output.resolve();app=app.resolve();package=package.resolve()
    preflight(source,output)
    if output.exists() and not resume:raise ValueError('output exists; use --resume')
    output.mkdir(parents=True,exist_ok=True)
    # The package input is local and exact; no automatic runtime download.
    runtime,pins=inputs(app,package,components)
    catalogue=json.loads(packages.get('/v1/compat'))
    blocked={r['app_id'] for r in catalogue.get('anti_cheat',[]) if r['status']=='blocked'}
    for appid in games:
        if type(appid) is not int or not 0<appid<=0xffffffff or appid==480:raise ValueError('invalid Steam app ID')
        target=output/str(appid);receipt=target/'result.json'
        if receipt.exists() and resume:continue
        target.mkdir(exist_ok=True)
        if appid in blocked:
            receipt.write_text(json.dumps(dict(state='skipped',reason='blocking anti-cheat'))+'\n');continue
        try:
            with session(source,app,package,runtime,target) as current:
                build=current.build(appid)
                # Normal exit imports completed recordings and retires the raw
                # launch directory. Remember completed names before launch instead
                # of requiring that already-retired launch.json afterwards.
                baseline=json.loads(current.shell("from pathlib import Path\nimport json\nroot=Path.home()/'build/limen/shaders/v1/steam-%d/kosmickrisp/recordings'\nnames=[p.name for p in root.glob('capture-*')]\nif len(names)>4096:raise ValueError('too many existing captures')\nprint(json.dumps(names))\n"%appid))
                began=time.time();current.rpc(dict(action='launch-steam',app_id=appid))
                time.sleep(max(10,min(seconds,1800)))
                windows=current.rpc(dict(action='list')).get('windows',[])
                for window in [w for w in windows if w.get('app_id')=='steam_app_'+str(appid)]:current.rpc(dict(action='close',id=window['id']))
                for _ in range(30):
                    if not any(w.get('app_id')=='steam_app_'+str(appid) for w in current.rpc(dict(action='list')).get('windows',[])):break
                    time.sleep(1)
                else:
                    receipt.write_text(json.dumps(dict(state='skipped',reason='game needs a launcher, sign-in, confirmation or manual exit'))+'\n');continue
                if current.build(appid)!=build:raise ValueError('Steam build changed during capture')
                # Recovery validates and seals exited device stores. Never read a
                # mutable live capture or re-label an older build's recording.
                script="""from pathlib import Path
import json,os,runpy
m=runpy.run_path('/usr/local/bin/limen-shader-cache');m['recover_capture_stores'](dict(os.environ))
root=Path.home()/'build/limen/shaders/v1/steam-APP/kosmickrisp/recordings'
result=[]
baseline=set(BASELINE)
for folder in root.glob('capture-*'):
 try:
  if folder.name in baseline or (folder/'profile.json').stat().st_mtime<BEGAN:continue
  p=json.loads((folder/'profile.json').read_bytes())
  if not folder.name.startswith(p.get('session','')+'-device-'):continue
  engine=p.get('application',{}).get('engine')
  if engine not in ('DXVK','vkd3d','Source2','Quantic Dream Engine'):continue
  if p.get('application',{}).get('name','').lower() in ('launcher.exe','explorer.exe'):continue
  m['validate_recording'](folder/'recording.foz',bound=True)
  result.append(dict(folder=str(folder),engine=engine,bytes=(folder/'recording.foz').stat().st_size))
 except (OSError,ValueError):continue
print(json.dumps(sorted(result,key=lambda r:r['bytes'],reverse=True)))
""".replace('APP',str(appid)).replace('BEGAN',str(began)).replace('BASELINE',repr(baseline))
                captures=json.loads(current.shell(script,120))
                if not captures:raise ValueError('no closed game capture; launchers and empty runs are not packages')
                selected=captures[0];folder=selected['folder']
                if not re.fullmatch(r'/home/limen/\build/limen/shaders/v1/steam-[0-9]+/kosmickrisp/recordings/capture-[a-f0-9]{32}-device-[0-9]+-[0-9]+',folder):raise ValueError('unexpected capture path')
                local=target/'recording';local.mkdir()
                for name in ('profile.json','complete.json','recording.foz'):
                    current.copy(f'limen@{GUEST_HOST}:{folder}/{name}',str(local/name))
                packages.scan([local])
                guest_replay(current,appid,folder,target)
                current.collect_air(local/'profile.json',target)
                key=identity(pins,appid,build,selected['engine'],local/'profile.json')
                (target/'key.json').write_bytes(packages.canonical(key))
                receipt.write_text(json.dumps(dict(state='prepared',build_id=build,route=key['route'],profile=key['device_profile_sha256'],unattended=True))+'\n')
        except (ValueError,OSError,subprocess.SubprocessError) as error:
            if not receipt.exists() or 'prepared' not in receipt.read_text():
                receipt.write_text(json.dumps(dict(state='skipped',reason=str(error)))+'\n')
            if 'clone retained' in str(error):raise
        if not receipt.exists():receipt.write_text(json.dumps(dict(state='skipped',reason='no package produced'))+'\n')


def replay(appid,recording,source,app,package,components,output,build=None):
    """Compile an existing recording on a disposable clone of a source where
    the game's current build is installed. Writes key.json, air/ and replay.log.

    The recording keeps its own profile, so the package key's device profile
    is the recording's. The build is the source's installed build, which is
    how an older build's recording seeds a newer one. Replay runs no game
    code, so a source without the game (a fresh curator root) works when
    ``build`` names the build to key on; an installed build still wins."""
    import shader_packages as packages
    source=source.resolve();output=output.resolve();app=app.resolve();package=package.resolve();recording=recording.resolve()
    preflight(source,output)
    if output.exists():raise ValueError('output exists')
    output.mkdir(parents=True)
    runtime,pins=inputs(app,package,components)
    profile=packages.strict_json((recording/'profile.json').read_bytes())
    engine=profile.get('application',{}).get('engine')
    if engine not in ROUTES:raise ValueError('recording engine has no packaged route')
    packages.pipeline_count(recording/'recording.foz')
    packages.scan([recording])
    with session(source,app,package,runtime,output) as current:
        build=current.build(appid) or build
        if not build:raise ValueError('game is not installed in the source')
        folder='/home/limen/build/limen/curator-replay/'+packages.digest(recording/'recording.foz')[:32]
        current.shell("from pathlib import Path\nPath(%r).mkdir(parents=True,exist_ok=True)\n"%folder)
        for name in ('profile.json','complete.json','recording.foz'):
            current.copy(str(recording/name),f'limen@{GUEST_HOST}:{folder}/{name}')
        guest_replay(current,appid,folder,output)
        current.collect_air(recording/'profile.json',output)
        key=identity(pins,appid,build,engine,recording/'profile.json')
        (output/'key.json').write_bytes(packages.canonical(key))
    (output/'result.json').write_text(json.dumps(dict(state='replayed',build_id=key['build_id'],route=key['route'],pipelines=packages.pipeline_count(recording/'recording.foz')))+'\n')
    return key
