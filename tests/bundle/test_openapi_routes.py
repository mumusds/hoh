"""M4-OPENAPI-SPECS and CR062-OBS-1 (lead ruling CRB-2, options C and D): every operation contracts/openapi.json declares
is routed by the host's router (fn routes in crates/hoh-app/src/host/http.rs) or listed in DEFERRED with its owner, and
every /v1 route the router declares is in contracts/openapi.json. A source guard on the router's `.route("...", ...)`
literals: nothing is built or run, and a router this reader cannot read fails the guard instead of passing it."""
import json,re,unittest
from unittest import mock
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

    # PK10-R-150: every form the review found fails the guard (or, a commented-out route, is no route).
    # The reviewer's mutants M-B7a and M-B7b (pk10-review-agy-evidence/run_mutants.py) are applied to this fn routes.
    ROUTES=('fn routes(shared: Arc<Shared>, via: Via) -> Router {\n    Router::new()\n'
            '        .route("/v1/runs/{run_id}", get(get_run))\n'
            '        .route("/v1/runs/{run_id}/team", get(list_team))\n'
            '        .fallback(no_route)\n        .method_not_allowed_fallback(no_route)\n}\n')
    TEAM='.route("/v1/runs/{run_id}/team", get(list_team))'

    def assertRefused(self,source,message):
        with self.assertRaises(ValueError) as refused:router_routes(source)
        self.assertEqual(str(refused.exception),message)

    def test_m_b7a_a_cfg_gated_route_is_refused(self):
        mutant=self.ROUTES.replace(self.TEAM,'#[cfg(feature = "never")]\n        '+self.TEAM,1)
        self.assertNotEqual(mutant,self.ROUTES)
        self.assertRefused(mutant,'fn routes has a #[cfg attribute: a conditional route this guard does not read')

    def test_m_b7b_a_route_in_a_nested_block_comment_is_no_route(self):
        mutant=self.ROUTES.replace(self.TEAM,'/* outer /* inner */ '+self.TEAM+' */',1)
        self.assertNotEqual(mutant,self.ROUTES)
        self.assertEqual(router_routes(mutant),{('get','/v1/runs/{}'):'/v1/runs/{run_id}'},
                         'Rust nests block comments: the team route is still inside the outer one')
        self.assertEqual(router_routes(self.ROUTES),{('get','/v1/runs/{}'):'/v1/runs/{run_id}',
                                                     ('get','/v1/runs/{}/team'):'/v1/runs/{run_id}/team'})

    def test_r150_a_an_unterminated_nested_block_comment_is_refused(self):
        self.assertRefused('fn routes() -> Router {\n    Router::new()\n        /* outer /* inner */\n'
                           '        .route("/v1/a", get(h))\n}\n','unterminated block comment')

    def test_r150_b_a_second_fn_routes_is_refused(self):
        seconds={'in a module':'mod v2 {\n    pub fn routes() -> Router {\n        Router::new().route("/v1/v2", get(h))\n    }\n}\n',
                 'at the top level':'fn routes() -> Router {\n    Router::new().route("/v1/v2", get(h))\n}\n'}
        for case,second in seconds.items():
            with self.subTest(case=case):
                self.assertRefused(self.ROUTES+second,'2 fn routes found: this guard reads exactly one')

    def test_r150_b_a_route_call_outside_fn_routes_is_refused(self):
        for name in ('route','nest','nest_service','merge','route_service','fallback_service'):
            for case,source in {'after':self.ROUTES+'fn serve(r: Router) -> Router {\n    r.'+name+'(x)\n}\n',
                                'before':'fn helper(r: Router) -> Router {\n    r.'+name+'(x)\n}\n'+self.ROUTES}.items():
                with self.subTest(call=name,case=case):
                    self.assertRefused(source,f'a .{name}( call outside fn routes: this guard reads routes in fn routes only')

    def test_r150_b_fn_routes_ends_at_its_own_closing_brace(self):
        self.assertRefused('fn routes() -> Router { Router::new().route("/v1/a", get(h)) }\n'
                           'fn other() -> Router {\n    Router::new().route("/v1/b", get(h))\n}\n',
                           'a .route( call outside fn routes: this guard reads routes in fn routes only')

    def test_r150_c_a_cfg_attribute_in_fn_routes_is_refused(self):
        for attribute in ('#[cfg(debug_assertions)]','#[cfg_attr(test, cfg(any()))]'):
            with self.subTest(attribute=attribute):
                self.assertRefused('fn routes() -> Router {\n    let r = Router::new().route("/v1/a", get(h));\n'
                                   f'    {attribute}\n    let r = r.route("/v1/debug", get(h));\n    r\n}}\n',
                                   'fn routes has a #[cfg attribute: a conditional route this guard does not read')

    def test_r150_c_a_cfg_macro_in_fn_routes_is_refused(self):
        self.assertRefused('fn routes() -> Router {\n    let r = Router::new().route("/v1/a", get(h));\n'
                           '    if cfg!(debug_assertions) { r.route("/v1/debug", get(h)) } else { r }\n}\n',
                           'fn routes calls cfg!(: a conditional route this guard does not read')

    def test_r150_c_an_if_expression_in_fn_routes_is_refused(self):
        self.assertRefused('fn routes(debug: bool) -> Router {\n    let r = Router::new().route("/v1/a", get(h));\n'
                           '    if debug { r.route("/v1/debug", get(h)) } else { r }\n}\n',
                           'fn routes has an if expression: a conditional route this guard does not read')

    def test_r150_c_a_match_expression_in_fn_routes_is_refused(self):
        self.assertRefused('fn routes(via: Via) -> Router {\n    let r = Router::new().route("/v1/a", get(h));\n'
                           '    match via {\n        Via::Tcp => r.route("/v1/tcp", get(h)),\n        Via::Unix => r,\n    }\n}\n',
                           'fn routes has a match expression: a conditional route this guard does not read')

    def test_r150_c_a_fallback_service_in_fn_routes_is_refused(self):
        self.assertRefused(self.ROUTES.replace('.fallback(no_route)','.fallback_service(ServeDir::new("web"))',1),
                           'fn routes calls .fallback_service(, whose routes this guard does not read')

    # PK10-R-151: a quote inside a char, byte or raw string literal delimits no string.
    def test_r151_char_and_byte_literals_delimit_no_string(self):
        for literal in ("'\"'","b'\"'","'\\''","'\\\\'"):
            with self.subTest(literal=literal):
                source=(f'const C: char = {literal};\nfn routes() -> Router {{\n    Router::new()\n'
                        '        // .route("/v1/commented", get(h))\n'
                        f'        .route("/v1/a", get(h).layer(limit(\'(\', b\')\', {literal})))\n}}\n')
                self.assertEqual(router_routes(source),{('get','/v1/a'):'/v1/a'})

    def test_r151_raw_strings_end_at_their_own_quote_and_hashes(self):
        for literal in ('r"a\\"','r#"one " .route("/v1/fake", get(h))"#','br##"x "# /* "##'):
            with self.subTest(literal=literal):
                source=(f'const R: &str = {literal};\nfn routes() -> Router {{\n    Router::new()\n'
                        '        // .route("/v1/commented", get(h))\n        .route("/v1/a", get(h))\n}\n')
                self.assertEqual(router_routes(source),{('get','/v1/a'):'/v1/a'})

    def test_r151_closing_skips_char_byte_and_raw_string_literals(self):
        text='f(\')\', b\'(\', r"\\", r#")"#, \'"\', x: &\'a T) + g(")")'
        self.assertEqual(closing(text,1),text.index(') + g'))

    def test_r151_an_unterminated_literal_is_refused(self):
        tail={'raw string':('const R: &str = r##"abc"#;\n','unterminated raw string literal'),
              'string':('const S: &str = "abc;\n','unterminated string literal'),
              'char':("const C: char = '\\u{22;\n",'unterminated character literal')}
        for case,(source,message) in tail.items():
            with self.subTest(case=case):self.assertRefused(self.ROUTES+source,message)

    # PK10-R-152: both tests look a deferral up by (method, template(path)).
    def test_r152_a_deferral_is_found_whatever_its_parameter_names(self):
        with mock.patch.dict(DEFERRED,{('get','/v1/runs/{id}/x'):'an owner'},clear=True):
            self.declared,self.routed={('get','/v1/runs/{}/x'):'/v1/runs/{run_id}/x'},{}
            self.test_every_openapi_operation_is_routed_or_deferred()
            self.test_every_deferral_is_declared_and_unrouted()

if __name__=='__main__':unittest.main()
