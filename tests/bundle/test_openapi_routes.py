"""M4-OPENAPI-SPECS and CR062-OBS-1 (lead ruling CRB-2, options C and D): every operation contracts/openapi.json declares
is routed by the host's router (fn routes in crates/hoh-app/src/host/http.rs) or listed in DEFERRED with its owner, and
every /v1 route the router declares is in contracts/openapi.json. A source guard on the router's `.route("...", ...)`
literals: nothing is built or run, and a router this reader cannot read fails the guard instead of passing it."""
import json,re,unittest
from helpers import ROOT

ROUTER=ROOT/'crates/hoh-app/src/host/http.rs'
OPENAPI=ROOT/'contracts/openapi.json'
# OpenAPI 3.1 path item operations; axum's MethodRouter has a function of the same name for each.
METHODS=('get','put','post','delete','options','head','patch','trace')
# What a method router chain may add besides methods without changing which path and method it serves.
MODIFIERS=('layer','route_layer','with_state')
# Router calls that add routes this reader does not see: one of them in fn routes fails the guard.
UNREAD=('nest','nest_service','merge','route_service')
# Declared in contracts/openapi.json, not routed yet: (method, path) -> owner. An entry leaves when its owner routes it
# (or a CR removes the declaration); a stale entry fails test_every_deferral_is_declared_and_unrouted.
DEFERRED={
    ('get','/v1/specs'):'M6-T02 (CR-031)',
    ('get','/v1/capabilities'):'owner decision pending (lead ruling CRB-2)',
}
# Routed under /v1, not declared in contracts/openapi.json: (method, path) -> reason. None.
UNDECLARED={}

def template(path):
    """A path template with its parameter names dropped: OpenAPI's /v1/runs/{run_id} and axum's /v1/runs/{run_id} (0.8)
    or /v1/runs/:run_id (0.7) are one template; a wildcard {*rest} stays distinct."""
    path=re.sub(r'\{\*[^}/]+\}','{*}',path)
    path=re.sub(r'\{[^}*/][^}/]*\}','{}',path)
    return re.sub(r'(?<=/):[^/]+','{}',path)

def closing(text,start):
    """The index of the parenthesis closing the one at text[start]; parentheses inside string literals do not count."""
    depth=0;i=start
    while i<len(text):
        ch=text[i]
        if ch=='"':
            i+=1
            while text[i]!='"':i+=2 if text[i]=='\\' else 1
        elif ch=='(':depth+=1
        elif ch==')':
            depth-=1
            if depth==0:return i
        i+=1
    raise ValueError('unbalanced parentheses')

def uncommented(source):
    """`source` without its // and /* */ comments (a commented-out .route( is no route); string literals are kept whole,
    so a // inside a path is no comment."""
    out=[];i=0
    while i<len(source):
        if source[i]=='"':
            j=i+1
            while source[j]!='"':j+=2 if source[j]=='\\' else 1
            out.append(source[i:j+1]);i=j+1
        elif source.startswith('//',i):
            i=source.find('\n',i)
            if i<0:break
        elif source.startswith('/*',i):
            end=source.find('*/',i+2)
            if end<0:raise ValueError('unterminated block comment')
            out.append(' ');i=end+2
        else:
            out.append(source[i]);i+=1
    return ''.join(out)

def chain(expr):
    """The calls of a method router expression at depth 0: get(h).layer(l) -> ['get', 'layer']; a qualified function
    (axum::routing::get) by its last name."""
    names=[];depth=0;segment=''
    for ch in expr+'.':
        if ch=='.' and depth==0:
            m=re.match(r'\s*(?:[A-Za-z_]\w*::)*([A-Za-z_]\w*)\s*\(',segment)
            if not m or closing(segment,segment.index('('))!=len(segment.rstrip())-1:
                raise ValueError(f'not a call chain: {expr.strip()!r}')
            names.append(m.group(1));segment='';continue
        if ch=='(':depth+=1
        elif ch==')':depth-=1
        segment+=ch
    return names

def router_routes(source):
    """{(method, template): path} of fn routes in `source`, comments left out. Raises ValueError for anything the guard
    cannot read: no fn routes, a .route( without a string literal path, a method router that is not
    METHOD(...)[.METHOD(...)|.MODIFIER(...)]*, or a call that adds routes elsewhere (UNREAD)."""
    m=re.search(r'^(?:pub(?:\([^)]*\))?\s+)?fn routes\(.*?^\}',uncommented(source),re.S|re.M)
    if not m:raise ValueError('fn routes not found')
    body=m.group(0)
    for name in UNREAD:
        if re.search(r'\.'+name+r'\s*\(',body):raise ValueError(f'fn routes calls .{name}(, whose routes this guard does not read')
    routes={}
    for call in re.finditer(r'\.route\s*\(',body):
        end=closing(body,call.end()-1);args=body[call.end():end]
        lit=re.match(r'\s*"([^"\\]*)"\s*,(.*?),?\s*$',args,re.S)
        if not lit:raise ValueError(f'a .route( without a string literal path: {args.strip()[:80]!r}')
        path,expr=lit.groups();names=chain(expr)
        if names[0] not in METHODS or any(n not in METHODS+MODIFIERS for n in names[1:]):
            raise ValueError(f'route {path}: method router {names} is not a method followed by methods or {MODIFIERS}')
        for method in (n for n in names if n in METHODS):routes[(method,template(path))]=path
    return routes

def openapi_operations(spec):
    """{(method, template): path} of every operation in an OpenAPI document."""
    return {(method,template(path)):path for path,item in spec['paths'].items() for method in item if method in METHODS}

class OpenApiRoutes(unittest.TestCase):
    def setUp(self):
        self.routed=router_routes(ROUTER.read_text(encoding='utf-8'))
        self.declared=openapi_operations(json.loads(OPENAPI.read_text(encoding='utf-8')))

    def test_every_openapi_operation_is_routed_or_deferred(self):
        missing=sorted(f'{m.upper()} {path}' for (m,t),path in self.declared.items()
                       if (m,t) not in self.routed and (m,path) not in DEFERRED)
        self.assertEqual(missing,[],f'declared in {OPENAPI.relative_to(ROOT)}, not routed by fn routes in '
                                    f'{ROUTER.relative_to(ROOT)} and not in DEFERRED with an owner')

    def test_every_deferral_is_declared_and_unrouted(self):
        stale=sorted(f'{m.upper()} {path}: '+('routed' if (m,template(path)) in self.routed else 'not declared')
                     for m,path in DEFERRED if (m,template(path)) in self.routed or (m,template(path)) not in self.declared)
        self.assertEqual(stale,[],'DEFERRED entries to remove')
        self.assertTrue(all(isinstance(owner,str) and owner.strip() for owner in DEFERRED.values()),'a deferral without an owner')

    def test_every_v1_route_is_declared_in_openapi(self):
        undeclared=sorted(f'{m.upper()} {path}' for (m,t),path in self.routed.items()
                          if (path=='/v1' or path.startswith('/v1/')) and (m,t) not in self.declared and (m,path) not in UNDECLARED)
        self.assertEqual(undeclared,[],f'routed by fn routes in {ROUTER.relative_to(ROOT)}, not declared in '
                                       f'{OPENAPI.relative_to(ROOT)}')

    def test_the_router_reader_reads_every_route_form_and_refuses_the_rest(self):
        source=('fn routes(shared: Arc<Shared>) -> Router {\n    Router::new()\n'
                '        .route(\n            "/v1/commands",\n            post(submit).layer(Limit::max(LIMIT)),\n        )\n'
                '        .route("/v1/runs/{run_id}", get(super::query::get_run))\n'
                '        .route("/v1/runs/:run_id/tasks", axum::routing::get(tasks).post(add))\n'
                '        .route("/v1/x(y)", get(h))\n'
                '        // .route("/v1/commented", get(h))\n'
                '        /* .route("/v1/block", get(h))\n           .route("/v1/block2", get(h)) */\n'
                '        .route("/v1/x//y", get(h)) // a trailing comment\n'
                '        .fallback(no_route)\n}\n')
        self.assertEqual(router_routes(source),{('post','/v1/commands'):'/v1/commands',('get','/v1/runs/{}'):'/v1/runs/{run_id}',
                                                ('get','/v1/runs/{}/tasks'):'/v1/runs/:run_id/tasks',
                                                ('post','/v1/runs/{}/tasks'):'/v1/runs/:run_id/tasks',('get','/v1/x(y)'):'/v1/x(y)',
                                                ('get','/v1/x//y'):'/v1/x//y'},
                         'a commented-out route is no route; a // inside a path literal is no comment')
        refused={'a constant path':'        .route(RUNS, get(h))\n','any()':'        .route("/v1/a", any(h))\n',
                 'on()':'        .route("/v1/a", on(MethodFilter::GET, h))\n','a nested router':'        .nest("/v1", api())\n',
                 'a merged router':'        .merge(other())\n','a route service':'        .route_service("/v1/a", svc)\n',
                 'a fallback in the chain':'        .route("/v1/a", get(h).fallback(f))\n'}
        for case,line in refused.items():
            with self.subTest(case=case),self.assertRaises(ValueError):
                router_routes('fn routes() -> Router {\n    Router::new()\n'+line+'}\n')
        with self.assertRaises(ValueError):router_routes('fn other() {}\n')

if __name__=='__main__':unittest.main()
