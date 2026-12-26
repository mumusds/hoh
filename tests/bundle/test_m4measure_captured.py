"""M4-T10 S2-B r6 phase C (DC-T10S2B-OBS r6 A1.7): a real captured run in tests/bundle: the sealed files of one run of the
TUI, its host, the driver and the proxy (m4measure_tui.rs, two inputs at 80x24), and the report the measured m4_measure's
replay wrote. It is bound by its digests (FILES) and goes through the phase's own path: the primitive invariants (A1.2), the
binding (A1.7), R4, the Model and the converters. Every other test of tests/bundle reads synthetic logs.

The files hold the test's isolated home only: its synthetic token is masked in them (C1). When the producers' records change,
record a run again (`HOH_M4T10_RECORD=DIR cargo test -p hoh-app --test m4measure_tui -- --exact
t10s2b_r6c_every_field_of_a_real_runs_report_and_record_is_held`), then FILES are its files' sizes and digests in this order and
BLOB the base85 of the xz of their bytes, one after the other."""
import base64, copy, hashlib, json, lzma, shutil, sys, tempfile, unittest
from pathlib import Path
from helpers import ROOT

PKG = ROOT / 'scripts/product/m4measure'
sys.path.insert(0, str(PKG))
import tui_path  # noqa: E402
from test_m4measure_bound import SEALED, Run, invalid, outputs  # noqa: E402

FILES = {
    'proxy-calls.jsonl': (30857, 'f19af682cfb949e6e8bda8d2c4a036acc7ba837e39dbdb91f9ef8eb96aac7eb5'),
    'proxy-c2h.bin': (1618, '66b9cef57761f84b95b786f99f027af83499ce610f0b472a6271c2ec6a697d40'),
    'proxy-h2c.bin': (17409, 'b328a547419546e81093e797e026accbf2fd2098f502bd23bd601916739c3122'),
    'proxy.jsonl': (10807, 'bb93852b0b00fd3034758a7e9e79c3978a79fd8fca387561574cae81d9fbb931'),
    'driver-calls.jsonl': (28449, '8a3b76fb41f5f00aba93b7145be46d74577a24cb3d5002624cdbbea1a6ac1a11'),
    'driver-pty.bin': (4214, 'f07160bdef9068e2e2be250ad44db102db958258316cb6d17e06faa91b08605d'),
    'driver-plan.json': (82, 'ab73f6f703b3d6b40ca76ae630700f9dc21314aa149070701c776a322f66dc9c'),
    'driver.jsonl': (3528, 'feeffbd68c0f4476192ea428e89c0e01d7b41828ea4862b1ac7b33b5124ca7a4'),
    'replay.json': (28523, 'fea4439484b79a438a29668c6e0505d5ab5bf6deb830761a234dedc52848fa1a'),
}


def captured(test):
    """The run's directory, as its producers and its replay left it."""
    d = Path(tempfile.mkdtemp(prefix='m4t10s2b-real-'))
    test.addCleanup(shutil.rmtree, d)
    data = lzma.decompress(base64.b85decode(''.join(BLOB.split())))
    at = 0
    for name, (size, sha256) in FILES.items():
        part = data[at:at + size]
        at += size
        test.assertEqual((len(part), hashlib.sha256(part).hexdigest()), (size, sha256), name)
        (d / name).write_bytes(part)
    test.assertEqual(at, len(data))
    return d


class T10S2BR6CCaptured(unittest.TestCase):
    """A1.7's fixture: what holds of the synthetic run holds of a real one."""

    def test_s2b_r6c_a_captured_run_binds_and_gives_its_numbers(self):
        run = Run(self, real=captured(self))
        self.assertEqual(run.primitive, {'proxy': [], 'driver': []})   # A1.2, B5 and C3 on the real write-outs
        self.assertEqual({s['name']: s['sha256'] for s in run.report['sources']},
                         {n: sha256 for n, (_, sha256) in FILES.items() if n != 'replay.json'})
        record = run.bind()
        self.assertEqual((record['valid'], run.said), (True, []))
        m = run.read()
        self.assertEqual(m.invalid, ())
        # Each number is a stamp of the live journals the producers wrote: read here from the files, by the lines' own names.
        live = {p: [json.loads(line) for line in (run.d / f'{p}.jsonl').read_bytes().splitlines()] for p in SEALED}
        first = {line['kind']: line for line in reversed(live['driver'])}
        typed = [line for line in live['driver'] if line['kind'] == 'input']
        # The attach's outcome, then each input's: the frame it names.
        hits = [live['driver'][line['of']] for line in live['driver'] if line['kind'] == 'outcome']
        self.assertEqual({line['kind'] for line in hits}, {'frame'})
        got = tui_path.input_samples(m)
        self.assertEqual([(s['start_mono_ns'], s['input'], s['expected']) for s in got['samples']],
                         [(line['mono_ns'], line['key'], line['expected']) for line in typed])
        self.assertEqual([s['latency_ns'] for s in got['samples']], [3164946, 2290172])
        self.assertEqual([s['visible_mono_ns'] for s in got['samples']], [line['mono_ns'] for line in hits[1:]])
        attach = tui_path.attach_window(m)
        self.assertEqual((attach['start_mono_ns'], attach['first_screen_mono_ns'], attach['stable_mono_ns'], attach['head_seq']),
                         (first['attach']['mono_ns'], hits[0]['mono_ns'], first['settle']['stable_mono_ns'],
                          next(x['watermark'] for x in live['proxy'] if x.get('watermark'))))
        facts = tui_path.cache_facts(m)
        asked = [line for line in live['proxy'] if line['kind'] == 'request']
        self.assertEqual(sorted((r['path'], r['start_mono_ns']) for r in facts['requests']),
                         sorted((line['path'], line['mono_ns']) for line in asked))
        self.assertEqual(tui_path.command_facts(m)['commands'], [])
        self.assertEqual(tui_path.input_verdict(m)['reason'], 'OBSERVATION_INVALID')   # one size, two inputs: no round

    def test_s2b_r6c_a_captured_runs_edited_file_is_refused_by_its_invariants(self):
        # Every sealed file with one change, its new digest in the report: what is left to see it is A1.2 and R-1851. None:
        # the converters' outputs are the captured run's: the plan, which only the replay reads.
        run = Run(self, real=captured(self))
        run.bind()
        same = outputs(run.read())
        self.doCleanups()
        for name, old, new, word in (
                ('proxy-calls.jsonl', b'{"g":3,', b'{"g":4,', 'proxy'),
                ('proxy-c2h.bin', b'GET /', b'PET /', 'proxy'),
                ('proxy-h2c.bin', b'"status":"ok"', b'"status":"no"', 'proxy'),
                ('proxy.jsonl', b'"watermark":19', b'"watermark":18', 'proxy'),
                ('driver-calls.jsonl', b'{"g":3,', b'{"g":4,', 'driver'), ('driver-pty.bin', b'\x1b', b'\x1c', 'driver'),
                ('driver-plan.json', b'"80x24"', b'"80x25"', None),
                ('driver.jsonl', b'"expected":"> a"', b'"expected":"> b"', 'driver'),
                # The same JSON value in other bytes: no line the report publishes (C16.4).
                ('driver.jsonl', b'"cursor":', b'"cursor": ', 'driver')):
            with self.subTest(file=name, new=new):
                d = captured(self)
                data = (d / name).read_bytes()
                self.assertIn(old, data)
                (d / name).write_bytes(data.replace(old, new, 1))
                report = json.loads((d / 'replay.json').read_bytes())
                next(s for s in report['sources'] if s['name'] == name)['sha256'] = \
                    hashlib.sha256((d / name).read_bytes()).hexdigest()
                (d / 'replay.json').write_text(json.dumps(report))
                run = Run(self, real=d)
                record = run.bind()
                if word is None:
                    self.assertEqual((record['valid'], run.said, outputs(run.read())), (True, [], same))
                else:
                    self.assertEqual((record['valid'], record['reasons']), (False, [word]), run.said)
                    invalid(self, run.read(), word)
            self.doCleanups()   # the run's own primitive problems (Run) are the next one's no more

    def test_s2b_r6c_a_captured_runs_lifecycle_is_held_by_r4(self):
        from test_m4measure_rebound import placed     # late: it takes its run from here
        run = Run(self, real=captured(self))
        run.bind()
        control = placed(run.report['journal'], run.report['driver']['journal'])
        self.assertEqual((control.invalid, outputs(control)), ((), outputs(run.read())))
        for half, kind, change, row in (
                ('proxy', 'exit', {'status': 1}, 'proxy.exit'), ('proxy', 'swap_back', {'restored': False}, 'proxy.swap_back'),
                ('driver', 'registered', {'pid': 1}, 'driver.registered'),
                ('driver', 'tui_exit', {'exit': None, 'signal': None}, 'driver.tui_exit'),
                ('driver', 'proxy_exit', {'killed': True}, 'driver.proxy_exit'),
                ('driver', 'exit', {'status': 3}, 'driver.exit'), ('driver', 'begin', {'capture': 'off'}, 'run.capture'),
                ('proxy', 'begin', {'boot_id': '00000000-0000-4000-8000-000000000000'}, 'run.boot'),
                ('proxy', 'begin', {'pid': 1}, 'run.proxy'),
                # The first connection at the proxy's own start, before the TUI was spawned.
                ('proxy', 'accept', {'mono_ns': run.report['journal'][0]['mono_ns']}, 'run.window')):
            with self.subTest(row=row):
                logs = {'proxy': copy.deepcopy(run.report['journal']), 'driver': copy.deepcopy(run.report['driver']['journal'])}
                next(x for x in logs[half] if x['kind'] == kind).update(change)
                invalid(self, placed(logs['proxy'], logs['driver']), f'R4 {row}: ')


# The run's files (FILES), xz, base85.
BLOB = """
{Wp48S^xk9=GL@E0stWa8~^|S5YJf5;p#3y)Lj5Qh=}4hD4i3;CAl8W9sLayM~}V@`dXlQOpHR2jB)c#=xpLCOEi~zAUm7Crsttk;TWkc9d)mLxG@{eM
0rTVTP5#svlow=9;YAFy4(np;KN8gS5D(cAD%d5PNUAZBt%#Ee&cd)xpDgQjE@I{m%T`Mu{hFCIgiK>Dhk4g^0YLoavxIn;oo8*5%$2DwfwYtq1-)^T`
o$zVhaI7>j|FDJj)aj2epyj;_;1GGz<@o0|u|?>sf##3(uz&vrKKr^(dA|dG;!Fzt_^J+X`op$teYc)I@gv8?A@p_lZy7yAl#OykK?ua|YBNLk3{`TZl
O~XNm!?rhoI23Py!WH(YuO>hD;?-i~Jk&_!H#*5VV5?UCqR8Op;Z_%8BW0-;DfK@C8Q6>QRaC-9ZHLK2kZ<3l#CYnZ_^Hu790(YJF?zS!1+Ud!kC{Okl
*%SUg^{G;(Ku)4CO1{(quO)l>YXE3-35GY_to2+Ddz9v|c%^U@67m9637tZkU1|j-r&`mUa&N-hp@FAf9VE)*o>zv-o1fUEPdSm$*w9OvbEepK_&HSLj
kP-@ID1=QOk@XF$myiOB=Ax8e{(pNG?P_(LD%J$(!;$Jw@&}eVk7nZNI$J4HVgi3NKZejNeHHh}ada55{TMjossk5kh7%2?XbX%K3)`!=&T6zM9pRme!
pDRpJJ9lHb;WH2#`BT-?KtFI5e`zRN_m^STid>zgowrD+XTg&0c9o5a6NzeKokS7qc$T^kEezzHWf)K-GIRzWnt5xrNh3LFm;4v{7*!x_zjZ#$@%!p(!
+5Ss+~Z&;qi7`qdo#t@mP1}k@>?t%X&vgy9!>`6ZL<w+c}Q(T|q5LL&w+Me13-;52TX#uJo0ok`yF1Bq5kIEDE@zgVHf$Z?jp<y@e_YKfKvfa1*_r8Fc
U@4X_}JLgG9>Hb?A`)`-lc=Smq;6oMgD>F0qaax)!kU!?ztr8Hm@g?Z6wN^QC>iQl%LSe$$7Vr)iThI)&`d*<o7a2DX$4g{ky@^5O8V|s+oDUf#b8RS;
&;@-U`YAo<i0YiN8XSMOO$d^1S(;$Iou!jS&V7B|70457|PxpfdKEiz<|4>bmVVX4-DP&UXccQID)OW)vlBz(?!ZOd*h)B6*%bsXTsQxdco5fInv@4HR
Ss|{n*Ri-uO2?)Vc7S%nJB{T$C)XCOJG*Z&bwPSP3NSIZb$M>Jw5QMEj=DKy0)<k{%NXr9zEp=c0blPEvItRuZVrgZ5sh5Y7uTZGz|nHfKV$MZN93Y%i
q;7=PXjd%X##8j4B#UDC1NY;ly^{*uCMW^XwoCjMz><s(Vu+#r6v%T=u9fPwy5KMmWV;whPGg#3gSt!J;+iyRqIwsq_SA^4pbB$q2n4T;|ksse2e|cr&
FjI)LHGW?4>OYLop_%wQ>GH4}`=OwOa4MlaB_k8_09A%=4+@V7+ssb0p+uc0#_Eudj;Y?#ZYIf-T83Lnzl+?7U><O^WLf{o_3!fH~j@KZo#bP~xH7ndw
zk5z`!L*9>=sDZ2(h$g`=&Y5h3Z1RYqM-Cy?i8EHP&aL=<j`(iA(b<mOReFo3iC%1tv`#Cff<O_{vDRKB(;zJ0s`aRz46B&BsBBdA*;B`aSa*vLOEGJs
<Svs)+Mf%nOekj@E)da4aN;F=ufqbZs9fQRlyHiZEPfwHRD40l^z6IgW$tzvcuvUF2qV-zE?~EgO&%6dw^;hEHG2rKM5dWs}s9fau<}dP<B1JO+2Ev3~
2R!nRTyGxD1Ta;_;nyvNa+$J;oT{k`BhwIYpO^HXdM9d`bt}dPoIWG5>^IY=RuUI+5c^P=&~k2Q;44`7vYYlYH`0X)EqV$I*EScxzbX^}N_><NOI=$Yk
3@AnbtLTRvD^b|uvfSZG$MOodb}f0<dH+)cjiNcqtV&t_arMO3_8*^{lQXfr5c!;W^P7up~Z8r0X+r>_%+~AXfCvsk_@oh`3rKSNf1HG6aLD-(->VU3a
()+=7<By;YG=s)u9_9=D&=7e5O5WnrOt9a)8h>9o2+3hE|>5dKEMV!)xUJouLZU_#>uBzAg7@ZKCk|g2mz85A+qjsBbD)H!WtXGz6XWUv49}wG^RfEAl
#b65@XHAXEY2PJ#vu1h=EufT|i%qMO?^<dCos7S7c?e=a7--e{T*2*(){uagJ|mjjBU0(E?KOAy>~$@_HaN$apzcc-_zG<+=oh7vq95Et4D*hfQh%v>B
u=33<_2s;8_1oB-Uc-t2R)X8V~+#=Dzmw5<`+VMeZVQxT3_$$L(XrIm!$7NqQZOURoMOA-5+vjYU02iJnv&w@FPl5+9bGk@1SvhJl^EjP=I)KUG=%Lo|
je;a_9XtPm18ZNhpA!1goho%CGpsIVocv|rba*ezH;?gJRbPlo9tuUdD&km<FES5?C@7n;`oIKyl`@0i$h1%h;nNI(;Sq-X(m|hFjMGkm7w|GtcyGA-o
5=O`BrDR9%nN)C7Be)i3I_4tYTkJ)-zQ73ztt@x*=2T+>fx56G&h%;qAdD=rSasye@CfEd0Q~Kw_T>(@OQ8b!47IFJpSz5dH4{|@m#;sHi`_MX)nK)b>
XjjmVOElhqWL_D=SAnL{2{-Qb*CRA`yI+O0B^8V!Tub{@>850NdHBCJt%+#9Z>oa)KG@m1;Y4f$c2j&3ZNpV$u3+C|sX#59{%%Iehujj~3rBg$w7?K==
f*SYim~L%O1VD*#TBYg~3cBrt);X}A+?+{mH;cYt|?zbl0)|Df_hRpJH=?ubNOW)drS8`Rh+fiCZ2gsX_0E!^jp&$O|;&qXB+6HUA^-rAnk*X#HRuEHK
8;^)w7%3kKESKZX1cT}LYTEDxECo=Jg6!N`4_99q9%v316I4k0=GLro?O3(oDwfwLlJK*h7?~5oA^ZJK6t^gR~%OC+^wk1aFu~^egsV#IGwmK8E?5b%J
2pP9OYr4d0+>`k8#1bAGZ<MmJ$1JU7b*MHm13XeHC<PZ<qvA2WSXTvZ*y%w>U?$N}{x_=<ttl2akTn{ya|B@&mR9DUrF|zfYURQQQY}qVG91hKSB!S$X
Bo%^=++=46s)N|3RkcP0;s<z9_e6;0P2#SPly7yHzdd#P(IRj@V5qL2HtVZM)I<AxOUC130*gIX^d@1f{P%={KvRAwMNQG7-J~v4_Bn;=$hPfS(|_}`g
ZaXz2%$K8|4^%-LTa9`%TfA1q&bxbfg{4S1TNHJ?FYo^?JMd1_x2In8xz00LogRZ?NdSB3zX*m$m>n#^hMgvfru`?B*ixWCus+M-t}AWKAsp&EW-Q#fv
-7MrdN23RrZl$;@=n@&kNahcMkH^^Y@iYO>i%ME%z8B?_n=(X(K}%;A3z7ID)b<CYx^#i%B`K&@z+kE6RjUbY;LY(t!tInGqTc}WAtM}^N3I+_Jl>qxw
O_G{LJGn}AnAJR7t2<G`NJk7Z5bj>>m(%bmCB{xpZMJQfK(|!s(;%_*%=$B=EYyufWx(wdxK!DN89{RO0(gYbNpU9a4px2ksF_Kp$GEpzus}G9Sk7JBW
@@xXIc2Y!<B%52bQ3lm0VLR#dP1?`W-|Zax@{h<wOVBUc;C5b)k#<<|Zv_z7Yo=gqMO@L37)_NuI{TcBh+Ab58<Th0iJrrX@vXo@P%)y!3|ooUTaBmas
B<&DaM7W*I7t~*r?Be`cPQQQ6P|P&`iS%3dpoY@18!9DINlJzA1GYM94yjTaTXFVy(>_SJi7eq?X$_pEo~b1m8=WQsKM6Q9+7dUQ-@@gt)E^|*pudg{;
uvLX@wjrTHF%BV;GF6Bv&(4#2*KITK;rK7`kcXh{d?>h1e2nQ70V=DEUj60|rq3%zL=vvWKCS_mX94MVP#lbiDD#yav7u6OSrLnNyFasHx8zhXj28Xv#
)9S&{!ZXnHsWXRJ-Ac+DU>%x^n01tT_oq_$1XT1opDJDd>5XzEZEq_jJ7^s#g8CP-r%jb=Z^7e&qh0=`gV-bjU=0Okz077%%X-X$kq+YNc3Dsw`RDZq2
yf~*Tk(q9QBPDne}jL$IFJkj`_m7PRJZZ**(*>8{uppto`ub7gOJ<#bKpc>>xEFaX9mQH+S!IXg1CLNIdtv$WXf02psYkavUFq%yj7pq4M^s9_)+J6qU
Z2RpBnjy0HQ)+$y2wWby(S%AFq<$-BBoSQ`IES=f|Gkyw%L3*(0`}9sOA2vu;@a)}ZcAI?=)4nZ)NVCXmOMq6E!F=d8zHMitEYk-4Yd%ZFNu(i52j|hs
8<;1evS)TCS(uJ;tAt-ef4>rY@VN6VTKzcsrt~Q88EA~0ts<c#yUss`bt9SpLREu!s+x9%wC_WnW?Z`4@2k=9}Lo7#szr_IpT*b$h@*0J^bv!90{nMWt
I#YjjSsK{l0VE)F-I?k>!+wD9q(5!U<_4fts_RB;2vx`C&Kqi}72az}IPS@(n-ZxIaKmYI^m$ix^_8KsMY@VKK*Eks66Z#lQ{;dd+Ij(V%&^DQ3J^`{(
ft-_=;H7g!PT{CvT>T&E8zCuU(vq{?B+UyRq_rqh}pO+aw1$WfGEsDcy&{KF)@aRs5lMu$@Exq;5EXi3ON(FP|F5=v6E0!FTh(oyCl)*Z&#6d+wI%!b)
lpW-2vhfNAsf~v0e!K%MzKh5dH%Qvf^M&7Z27{|^2`gr346~bjR2zFGtTE3!Xt~Ca#^MPv-D=V)Pyh}ld3@4S(SB-E}H9mK!^kF(!2M=5kZN_&OB3cEq
#K{DseCB<2x<(ml8KlqxaU1;k5<>d(QU$pU%LnS9>3;f?@ZbM9o1=A%;9dRWVvyrDRb;GOE7##dpP%5sp_wRkS^`cHKzBDODOXY2a4(-k-JsG3O)c6!0
iyvZ5U<Co)f}2Ep!`3Jc+)#0_RS33;(U`3g9%8PZ*p550e2Pgkx1o%yUOtZ3`4^S`i4EuO{}<UXqLkr#H0uMZo4kAl#dJ+gNQgN6<WGwwdikH0pvP!nS
xaZv=aH=03QMo6h$v4^)`?BtLl#2Jd*n@eM-sk)B`5zk07^vMiQ~J?+_U~v74d9O4l6d|M%lTs|RKjP<^0Bb0WS%-}KyIOq$p;HWb%C8Zb~p!BJ>0h8n
UO4gw0le@g0DcH~g7iz;t(0+i+#pcBqmXJ0oHcg?8bSBltf2+E1zr`mYv{ZRRS!G<MHkPF3fg?Mnyo$;+3Mz|eig5zxn<$jrmAM4YMggV{#W{KM7VJE*
i7mJ``X*bdqIa!s}ljqX5x5XXs#9r6o!{Rmof6jOHSl1<Iqw90Qd?ckSG->{KJkh_1(mlW&fcTC)7{M1gFQ@p#-j6cvpdSr(hbr|fCz5VYwM$fmBkhHP
zRfN@qJHx1O4SHLK6o+;U}!c3+LCykRV%+fPQ`i~x$AV3={n%PTF&z-2)e(@JdH>Y8yjHK8bY6-g?}ur>oQy+tIZ3bi!EqYyFFD!-PO|o0sAfJU_=tT2
>{FI@rq!&pw`r=PYBh(!H6)(pg*3DmCyopwJDkjbRxZJGJh1o)DMLL?-)B%q;g~p8wXiv$_Pa;Gewrh7Yo8&VXp19%<IAuQ=<!G_}I6`Yt7;pXeXwum9
An4W4bjtOH;?IIH8`zdIZ8Q8XPDqI19*Judr;65wBbhW-_l>6Mx(OZfVh0#gp84`}f+Glg;~FC!8UEOy@+Y3iM2{Q)v4Ev`B^NYlrO4gR@~JCSR=_vq)
ToulP9n!wD9TvXb5+ShBc3k?Dg8&im_aAB|y@nMu(<sLsC-in=1Ea(qkjvG3LqbYY>09YRbs1<dTdR+|_v`PQhX(%m8_<n+EWn`-*e5nWxfb^WyN;q0Q
vL|g?nNs;^1J`cL$XK)jq)3g65sA*J2&G7$hy8^9$v#%6I{>%WZWx<C~74TY|K+uea6iFj8OzVrhHQ1EE3KTPLRufE#?R;L_Q|W8(Suq-FlHHa9@9%69
gfNizlm$-bv2keAFh~;@0?;0W)^L^4QT1O7D#r?O>X>XmAESl^-1I2^Scpv3&)@v3Uy9PXj<Cdq?^3ZdTHRV9p->ZF683fR@>7tL_iDiukqO?9WyNX2r
CX$sU*{<>sn<a9f{kc7huXg}zrfPkZCd_$<8Rz2nfj}^5ikX&BnPY&QJsHKnM!mHlYK$6YMiUfk|>9^TsA&8$h2BoA8a+;vIBU2!QX09Ol`VqnqMHB4l
p27>KKfkWUMNH$3YDLWy51(fu;pFcpa`|3qJh@CmisN-Ex>DzrgQLRL;<~aHBvy;D{BIf1un7%>dj1T8qr<dyrZOr{_A(HzJ?ghLNZ!6o+KUsrWQpO~g
L(5eINvFJoxTXJ4LEZ7;Vd`aiOW^4qg!_1qqjrQAV@fARsseS&{)#vmpVuqVtqiX*Ph*=2+9R<Ti8$49jR3r`}|3*fV5m?w0|9YA!gEcKt+-blK^inDW
DxU|yYMeTihN!S^n%vGP!X{T`g`8pjQ;XISTHI!B1;1SV!0-v2oo|!YtNBCLA8TF9}JOuolS|70UOc2}-SJD;{poNRxq^L-F(Rtu<&k7xzcUh-1wnL8W
B$jeF4VraJ!0VzYFfsHfU)@zy(x?<PALSC!z5kZDGZz;8UL734h%JTUCTRe(mC=2&OL#}{YuzD+-nIZhl~K8`W^#8xImP?T@!sp%_KD!lq@?7Xh+^dPW
}h5sTysJvr#9|ve~~x1$4WEPG3yqLSsauXfNIRKadAHu-r#^?mgP%2^>K!B#@&SQRugtzXHb%XTI$o~cCc_+`$6~(_l|*%w|bcwEc(`%Jr6SCB~FpA)f
?QEl+ZKk99-F815h3->Eu?14)huNzysOUHyr6SXcG?Ia{3H#+&P_#;kw40BUcCM#V^k!{6^0SF~^;OEs?v3EGw<r@<7N>^X+Wqo(QVq%;FM0c<WZqIG#
Pj0fAS~y}Zgx=8ahZ1M|4%96~Ns$ExW}u~Q;vHj$LM7OXZMFS47Z2*Yg#a?^B930ONq+n3?{yl{q@xFU2$0B+2`S??HndPf0!-1UV1%I_t&vZ8Eg8#ox
0cP5x57PFj@SDKggF$5jt0u7(4-hXjU6>H1FV92HHi|=?Dk(Y2j_Lf?<_NNgDQUk=;17Vkxm)j=HSc$G`r4mz2Ump7#fr0nSaU`iRDr-Aha{kQ89+!Hq
*!e5F_`iUzk$|k#QsaDJEND6AWMXc`)y{+r4(x4hOLzc)Q4RS@Ta)lz$uKDuOTzh4s9G&MNvDGe3TH#Oz%c_33`^qtiS01NdU&Ckt@Z?pBMA~zFDKliG
BMLoxTrI8>q-`gA+>y3%DR+=yV&tl-S{C`x?{N)PNY7~;@+d;Pmh?B87k$2jR~J)u@if&eN;<c?Mh^rLSqTe#aXOpIzSZxXxkf`!^$r}2XxuXuTDGPAQ
a^)b-e)R6;<!&tJzr<Fq%+S*Wy3TpL#ch*s+#RhPX+%>KZJ`J)+?|R>4H1I|0(>NK8X+4Sa$u($${p-!XR}kPzB;rOp2Lth)?R)PQq>7;k*BP?#wtM>v
73C#2!Rlkz@I>U=jpX3*xOiYGx+=gH!qUz*->r<in>mvFO@__VJ(4UBzINl~f@XAqzxy-|;G(#nEqN^<D~Cwq2L+H5|o3AK5vl(nhHvPM>~Tc2<h%Cjo
pN%khU9`kr_kNWs|1~ERUES(9lW?g-%NzDq+mxA6_5sP(fR2(afKPKHAFKIqq*671gNAzSs$&yXIc;h=o@qv~$eik{H2_(D#SG~;br(BLTeXp8HbpdS=
^l`l>pR=7Ro()f3#I+nBq~bj$T;Mc3ew2KJW25W<VUVMvF_4j*lRwCmxEBuHie~pxq@dQKUMK8cyit)dRsq!K3i217vD`pKY83L#>E%pqq6kqr8dF`vB
AkE=E^dIAKG|6j7+UYTe-W^RVX!Sj5XHyC@c6=X(f?u57^)&tK21#0AyigAudkAGbpJ848QLFI3H`~xbk@uUucj{@jDzv5fIfd224yX8dV}cnHY-uarE
H17yW{7xh#R?{h397?$$~>h_RA~}gI<b072t91-dw~|`HHixRvbNcfZI{3<}n(D0*~<2bI+=q^x7hzhRD|@(z~ut86Y6Wc-P_6nijgEtH~@`n+(PPbnz
1<-#7(hN98z40JWKq-90bnE2yXzE`coSB|~!<GghP$jrn|i-`+8r&lFP0amvq-tA^oa>TRnMde#4<bXl>yc%h(b;SmkA>DaSL^oBy11&4mZ(zYz^jvV@
DtL-+<rK-Ja{Nh5W+p`tK;vT2r0aZIc&hM=0s(23{T-d?1Twi)qio%x3VvW_L`i2yBk^5NgM`IPZP*r6@+%Hz!KYEMrOVk;CCh0#C(&QdbY;dhNksR8X
6Gf>|NKhdKU1$B_mii+l(M7-^VBZWtZxc3hKZ!!wyYRIYWd&2PNUi@pqocN<W?(h9LsR?lkEOouc)Q<x5Qx5`6LqUqw1c`Fq%-k90>#ebp$^fdU$x{96
v?6yhpC9~6#LZ+yyM{S;zeK%0?2|hvWdf}^w!)OL|b-mbHF(2c+H75Xd;4-S%tzkQl*?JbDU#?U1p48IoaNa$Yyt}!<r8i(5w$(Aa5X-D+*J*0;OlO%{
b)JJ>bw1r{Vk5_rj;rfk9jz8;*UotR}AF|2=RF$f^!2z*%Dx@8<L#*Y{;e?Yw^K@M-A;b|+D_IB7q-S#m@<t$>ALdc}dp;=0-lV!pG{Jr&%c@i@X~81+
T&mKnmr78tHvaJGjKAqkLh<R@P#&lbG1ZQW5Iu#u7e&E#Rn3xtC>qKs~LDi^QL?9;%X!@-UhM=UZaQo+&x3U#KXAh{Ic-R%dRs*YU9vDLC)=2YG~a9H6
3x!IYx7fF0(Cs;!>fJ_C>DccQQ(Mn6<%bxQ;+*+35{o-g23Pe}m3Vqulx!u@Wg=VTMn7#hKk5KARy$RFwudN=F=3w+%QRx}aWf0O*g&I!j+FTIHa>s+i
<WDV39Ln-vkuRhkU4lf03layyucxax+TLl_h?V=&{vr!NA?Uv{KDt{wDvp)hkQ;q!&NuG+g93`382lcOr6M}a3>;W*xW(YxrXETNhP6PQWN1&+K__Ljd
Si=uQ%g*`3Y)&v_UThs@Qy8!;ZgT@X8C@}0jk|E4q`h@68X^5#C~8zyX7VsPU<9iXwkg^I>GV``Np|O8iXeO;u!RGlt*bHJOBCH(Y;gCieD*55l5WjIO
C;A4>fdIXc*rp(dcHb#fA?J*`d3TV9GyDbnH5Svh;WR*ig2TmGx5903{E`tAi7jk>-1Zz~h!Tl3ynU(UanPR*U9es`m!JZd#&f!vv?YdGYUn^6f98xgF
DLxa~$5W0W2##oatVM|ywN^jlxRZ|itocf%m`z8g!z(#z_Hj-|cjFDzBhoTu9;=4sVp$@~}%hu&e=+nWw3uk?IZN>$gS{n9L3NZb&3U}HG-h1KXs=J(G
?=;o_*Z=RO0%InV1aV(W%Wa>ZG!Z0UKQ@=^26y@*^EWLL;Kt<)U5RdMj6$FgI$3Q<>3_n2_S9fPmIF9W9kXgHVLO1dMtSS&dw&#@A`Q7Q0ZEqY{F9E+^
t?#BbN7Y9Ky#ZLj!nytz`=g-wQFO~L51-w~T9x-)!gVyR;Hy`TeHX{e?!)3e)I#xfP?CWC<l9#xr*0a_Fd+s%X@ONZ4m<LRuA=#2T`0<&jhWhPyL=Fsh
`LTU?*o3}XoBleeL5plTu+&3YM<~Io1Sd17)ncM1>$D7Uq|S6bsMJWb-7>1k8<eK53GRc>u5N8S0<RxYBtE8I>bJpADIHf@{<i#JT>Zz)t$wtxVY97y=
!|y3Nm~|8U>+d!d`VF0eH&Cx%>@rR7GpU=LseE_lxZS3TrlvLPeZ0S)lq!fxNU#Vqv=S>c=)9+rmskKB+k;6Mbzd=W!F*79I!>Rw#d=gUy%qM|ujt?Ys
`;TQyx0cSF&(SrF*R1}H;pfK$t9&oQyRO?9t(OUO?x50Kkc4{F2wG(Tr;zZSA|)Bf!)t~<-cp>%vQaQ>_|MZ39Qw#)PW>e$yJ(g)Aeih)-#gR%w2qb;|
e3oH+S7kv-!HSmZ8l3}GSDqvl+z2)NYQ&&O{<;BR)?Xzc+iqEHN_|pMEs;J#`uOXnF#;#jYqT;Yp8r$8P`+^0Yj7mS=aj4`X^X0ssUTPeeCxtW=tXzwl
CzJO~iNu}6aa$vK!G<p^;mo;be$%Jj>5QYI?>St}l}5iKvClcOg?=LPTQkIKNufw_WTwWXO2Le8saGdtGrY7qy}!^$3-Z2i*PcHr`0uxN*6Acoy)Iw<I
m{5Foho=Vs+TAGWGlQiB~S?SGf<1QrWPwEt?#L0EOrk;zjX0BkUbnefB1NNae9tC{C~;m!62Rq7)<Ke{c(LEbIsro*-OOYwu5R^kRMQIs1D99EgDtfx+
BXHCK`jMI~y1l`~OP!!%%2>1Lj`!TX2NDXd*`<)M%>0Kq}K-ye2vmV{byZ^p)WeBqFxt9zvmysvD&LvxXPh8}uwZcf&Si@L6{%kju~CP^g9z=#>j%O5J
n@c(cm>1~$MkqaM^W!l&8B^r`qVh3rjr+62=dJBL3qE|bv7YL)r2(o8y-C?2<I7U?WdNBmD_SSO8PTL)>NC!Jeul*DIh&X+}Q73$;x8a8NKGh6-yl`s7
ZS4XS>z-E&>LTtQ(piDeX+A~H7m+s%kkx6P&>PUuj6+y`#Gg^{Qk3!~c3^X}z$w-I&!qe_?9g4;RHwOM!3=VqQB1U+RYI3e2M$ce!fgf9xx0))dO_4nN
Xv+W@P~22Uh0D+_`Ke&|YBG>l<5aK-+x<_XA6UuvSmQ5o{#_$~WANUX(r>%8J{h0&69qHcI8cv;i`4dC;uOeE-+vvCAF%{#)H{aVc*8+BmHkPa*E7#<M
aq|&s;POdXg%V3)V1S*L*?QQN~TjKl@s`@0`W}0ZpbA+ntY5R>JE-+NY+4)<5H=wsq{zxLAMh+Bu6HCg|5&xe%r^#k4bsaI1rxCS}@wd=UP7H{6S>5aQ
f<Tk%}4PjVf0ogEGosBm@G=x_LwhP5n^hJ|Ky*B+Va){i}*ZYQ`AfHl41{I|toPWOt)B8`x7cBqLD>;b#SxP(PFc{JpI$aHt|yZ&|#%PfO)YtH>LSRM{
@<VJvtidNJfM0Qqj<96|@mLH4}l=xz|czr0lUfTQx+UYLrsB@wdu3qO*02LHNnC@BymN=iIAuW)zzaJYjVi26iBp>wP_sdhF2_qwH)D-~V_D`k@(kvos
zXiM>o$UeOr_9RbRU7wwT=b1a0bf!F>1ol+U4z_qlINkv-&{R)O<7L21p4ZRgDnNa<#r|=1*L@NWejLNkn`zJOf4#`k7l{<a4Ot6QNVLl^Ucd|t1l~{~
soE4_Q#*GLrgQ4Bu;GJBmdaoQz|Y|Z_5dS&EqjKbHd<TC8KXHj9M%N8oE=ZCD|;~S?w{>@>)1vSLY+W}$`jCz_Jc<q!NHm~MSY#B&y1~7`Lc$k+{@$Mv
Y|$?p;^LeWvY~DB{^goALc*awsANda6ne67YT;$g7yi0Hk|@t)u9XL9I#BTirKE*!eo{Pox<428)Fqu<R!Js)&qEu>dHN794O!Cuk+sg4I`ObX%fX6tE
biyV0cuHkZ<QP5h17VM!!@m&Bw=Y(kaS4=L?@qK{N;-%X54P?bKyuZo*YFN*NG!2rkBPe>{!m(|4*}cv-0OoTi|^cz<clm~op0Nh%{C0qM{*PW8!82wC
g@OOaNsfFLi7NnJ5ORUFR>QOxW7=!HKdswU)9iS&R#Lq~C!X2sAPi4_TgrAs*up)K)I8~1z-_$&H4pYBaHx;za8aSCJRuKne>Hzz&8#lBz4AgV>$8dXk
=yE5zUd@T13z^E=`;pa6i$Qp0Umg$HuHEDy*b~PAu-%8hWKZX7bJJ9b0e!9e8yuQ>UUj?~x38=`294T1H7pdJQ(f88K(s&PKXV`MppVAW^<oWmkiG3X}
lqr~vDh5RKk7#L+{%M4b5Run|o2KS5`T~E?fG+2fY6d6)sj9!Ak=h}BlnUp&{kMHc8+6SboI0)`#IC_3<GkD=yA2&Z<8n>I%k}*GB6eJn-MIqsR)91KY
i^Z}twg7ksPbkoOXT`5hZDYM<ja;I8GUkw9;RneDmq?=dFCO{36cT6zGJmt?UIxa>MBlQWHsV<V^p>At5Pu$I`rG=`vZ(XTMsPl#@{csE4M0oCeuojH*
uy7z6HBC4j`TC6k2aI`@LEjiCuf=S_edXP`_vuqL{R5-|PYZ;PDEIHt*!O&5l?~7Ii3n#m+^=TU6wSfa^8N>-z%U<360i%**B*!w~gegXXL{o1FuU3gG
tdMN<{wE6o|n0TJgmi#<WUK69<}T%F3lEpJ2&*7X(&ne{!e!fe3))16I@xpB!_%kHM!VjG9Q%5|}&h4REYOZ*knj2>6tVxa#pZSLrKcp0p-l5f5L`gw(
yNgf5J=R-8NmhW1L{PRF8S$=ek_zIL)H7yj?$Ctmz@&f~kCL{&lvd%TP)Dg_{+Iu4H7Zks}v<*Pj97dM!<DkiU!gBA!NKa)N9Md$`lbiZRiE6L=@LiU3
c4b=;PBk;q99GIhH_csQEL4lYIQ1z{>!a5&FP?d01-%c06@v+akyB$aBX~#DTxEEP=I$VR1$@E_XVJW=_Hj}C%D+f_>EouEyQbuG4w`I4u+MjCXKz$D3
4BhiuyWbBU#Hxrt!`$a*`ViyEaF~yj-eD9%;hc6g@iAJVMq!|Ag;SA1oq=8?!oo_5^@sI0Z$(in#tl{mXg9Gocfmo$~Q+H+&*hr4Lsg~I)Um2Vww^xVO
a&+noRY?F|VzMTr)Lh5s@Oyr4;ujz$+VYxdnW-%W7c+bY!GG9Vy}uR#sAt`gch&Ev6Aus)9Z%_%LkmWek^m=zv?$ic@$T<_cVKY%q~b{4n_aN4`v!9Rb
TwT=6~T3=~+2audj9;L0PXjyTn0$QuJjZg+wr|KX^C`+2;SV=Q+G_Q>e!?E>I`Z3=1m{;UuKI|+!(%!8tSmMpIa$luob{b+F#b|NAnX!-z!2n(}8eXD*
RIBbG4Afxs{W*jn_%JvoH?sOpO4eGX6*W~m5+@neZ=1gUp;I+RXpvFBxtObFcIY@k;lA*C)j6p0s9BhfT^&Dc=K{Cg+-3#>YRQs(kfDuc%Avm=;Z@OCU
$7ow;?b^82kK^gl;sEeepDh!;Jpg|XaB1coI}TdY%}FL`VBJsGqt@gixSzeR>4(=KQD^0>4=S$X6Qg!xCwD5Rx6`m(%hv4UE#7H3n-@kGToy0Z!a~X+N
cJsPlBi(9Kw8*0fQ8g5oMvJi<ENq!?0(F!1oL~2;T_m;(0XlXl-gm`TMcU7u;vqp=gvZISner&ea?q*OF4B{2DH@QD`c)f_|p20_bfU7(v!eAkCE#bD8
@@+?Th4G|Cxw$5e6xi4QW?*B94>_6Ub>=<d_tZug9@ts&-?4$G~n5u4e%`Ff%+n6C@n_Zc<Ch*=c-N{u_y)$UNO2idPKwene91)%o2D!DXp7-rI?E&0$
g2&KCjR!2-0SsUp?tXjrTa1)rjhk8Md#sfEc&NpMcpY7y9Ue_5~Us$tnK+FTfF@iC5P0n+@{!waRbs@V#M#>5N|8i8jU<#llE429eYEgB=)w6K_XOVMX
)veD*5qKw}g&ZclOK{C<fRTyAz#qvPiJot_wN>F`%urZSors;(m2~M*Eqv_!*6%Gt#ZpWr$){_p|CLop}$C$*hI&rXxsaR|*vblw}ypBcnGCKPI;k)v%
#Ae>G4{(pndSV)vaOkrF#c^wk-hJ?v7SN8MyY?OdI6bZ=%MZ5Ij2%al_FG}`VdKpaL&ngB-9ax+DI$ey%Q9YB-+-lI#J-sSH7I4rRnyjxt<D#)-LfF~r
`?stWop^ajJxbH&T_?vOEBL<tRK2S9n!hvES~i&E*)Jgr4FqVN!x{K3jd@3gI|Ohiky?q(C3(H$--=@6rQB>t@hYWOd_r!uJ4$_UJwMq$Pv8%=94R(5B
pLQj|&h8O*|Cl%))yLffTs{aA<PqbsM2`=QQhMn{K`sHq5+IM?goYv)r=UnG{#nct>4O>iY*yhoV}x!_;{zbd$}RP?f(0OQTZMV0_fiY}Y}R+Bc$MC8r
w7LC$M*?T|u2b`$$YveWKVUBa4(vj#33Q4Wc`K0x&v3E&xBApknoqS(1PSm!V3PT?cf1VIdo$LxOyC#daRokGDahntWZY(QpZsy9%c8c);CpyB4=pYF8
}_pLe>C%(!0&5Jt^1mmyr^=C(DQja!l%7ce?smz)mClE>)HQstO1O|Cr7f~h0(q**}W(erQWFJ!}Z}>D@tCUO^OmQc|C1{9N9WFBAp$4N7&_T+Es36V5
vGh04fF%j9x$pLNlVZ+h9Jrem&~2ug&)GxRlurT-VSqiq6bN~q8^)Em!#d27cYx|w$#`i9{d+?Gh;Je^L(}Z|1#%DiTqnk6g({~B?U?zw#FSXb7ya3Nx
{^0z@UE+NYP0)1Rd3YmxyP<Dd;TYELpn!tkF|d8?)xhC?HYbEKP3Q-Y>P%x_}^PfpOD9O@OD2SYU6rMjIG}Sd*sJ5nY!#&0?=KSm(I}IYoyILT|De0+}
k_Of*O65*(CGi`x7Z$x6pm$7aAU^#zA7qBt@LjWUeSlo@+v}G6LWU5&Zw$2dw%fWc3bv?lYq4P|FR4;@)yE)uAR0FBf8VQK#JGuG7p!Nws*^(QaA+9A(
oJa?VfBwnFHYt4hSAm7v*Z$+i3T`>_%u=d4Q4Hj}_25E+smScWB_5u5ULgw6tDKTkbF$M*NHXaUma#!B1+yT1yK*)K$;s6)OyCjTDugfVv|b&9T%MSHy
wTZA8U6|d4w$$07mT=}<ZwB`oUQ}+9-ypGD$`udpLD^q#e#E4%JoYUBZQ8;>+c=$QMf@bP*+L-%9@<-^vOh^UgD;7C_4F29qKJY}n_tFz>9`cV8+Hy~?
1aY?mB4VS>mHKug57bxT)EV33F+az>xqr`Ip;7gL@CqHFJtx|#OdBPFBbrNYFvx=nwRU(|LoaKa{XDZi6e{A71GRFHFeo2{nQj5f2g5jOJv7s#%XmW)m
|p^6&6*~DYq~!>cd~ldLF}P#l?NN%<8_HuyA%GiAA5nc7F24BnZ&==mY%PSAva4Y405nk7t7n4Gk5y#(ud#F9fSqtx0Wp_EZ&tfap!h`SX3i??n@Ql$K
jv`EGz!MQ9S*uU)V04RkO`=7blVR2R+YgkYXws!@*>FB~97)`NsgOhj5U!HM{w2B%tR7S0&C-$a`|!&WZ!1!rpJ#YnFKXU1LlUV1BR;0I(Y}UC>8=XfK
>fIfJnOm2Haj!%0K%0zn2O(aO5}mhM5voD-y`wxhq!Ek>o~w9b_c`WES-9qvD--74ES6wj>Y1gSI!9WHWufV~9MF}k`JI-CJUxrHNmRL{!9ni}Y5Wz<4
;Gl6&2z7NK>yLndE;wmI5CB`gfI+)g~YBb#rz#3Kxa+%`fSl-JRkj9RqeGu`^!Zl-F98#cpdY6H}O^Z&e@g`cd=@Q44msfvym6jNF$8jye>_ip^%Hz2q
7f{34k79~AQb>#IcUs<~cuvq^h^=>ztQXi>sj0rfy6m1Q(Tc$_c&JP!HiC$NOo?GA38av=sI%ROA{(b=^*E(lj|~WkuzmLW=21R`B-r9LyPMZ}MjwRtP
%B5$bdAIn<*3WGd`n-Q=%Y(vk|@M@G3@8I`Hec_cOoWmQs;v)xcTFeYz-x~N+{Y^R<()*G{U=QH{n-o953L-`LMCCqTuK}uCQC;N^o=1A8d_>m3}_`nW
niKU4Q~hz_l6C3!4|#K2yzR2T7^s71quW1-1l60@Tv89_yrlVkhIjF$cagRo{vP{1hSTE)C1eZKJ{DuX~|krt!#Qi~)+cl19$XRivV%0bYHUvzpLS%Pr
3ID$26hi#&{!UQV!cpCNyJr_3MLxgBf!A*f?ryZk7v@ltd>JLTzl#pEpZ<H{gyn+*O(-UL%qv_z0}q&s!TeH_}%YsoDhL7SH7K&djA%f&u}7BB~>ht?(
UQ^l(*rzs94bhR*ja(zZTm7H=3q9YBZ)e0QWV{xZWvfBi@jJO@pGh&iEaqF85EPbn%Q+ADq){fP8@s~Ny8R=A8^Yx+=z)EUWn#xG1T6t4!blHJ)Q>us_
+&9Jt^lT1sdOdgTbn7D2%3=DY5&t1K_Z;OEAKdfRg}AbZ;e=W-^{yD`*<W;Gc}bWg2tx2MSgGO}fn2Mq2Q7A!Qr&EGgmF#44(UjJJeWI9J{)rXyYbaP;
N{TZi7f!2#nrz{Y(!6B^!57m0?9soi#YG^gp!+XvD=h#Yzi2<<2U{jButDk;(|DT$7+~mzaUwG7hjQ;Qa&6Adne{zB}dIROAutOP^GI|<JkbssQ$DDv$
=s$kC9Ut#M61@U<tF%faB#cfN$-{WbA5DJWy9{UY2ayiJu~ivDVzNc5DRsu8$pEk5vA{ohiI!zCq-O{Z8b8vJ}IQ7HAA2)&u9w2cFbD-9v@34;~*E7Lx
*)@<V%?xP3x~ZRF3_6aaXWl$?}dB50Q1ryO3*KEOQKyy6w3HZ0m8sPHfIz-kb#@1QOHg~X))gW}NbbkZQtKGlvLQ;iWDC{ghoH^QDRWhiaBN{Um`+!u>
0o>0zX-%d;l(RO@`B3<%dNKMbsacju<qpVHyUs;JNh%W9NA};R*S;cqbOF|GvYzH3Ac;9==EInfUy+PbUg7(vIkx^@^cKF-jFk)Dhq3H~;2I%NN8!LZj
8I@9?%>f1=X~qFyTe+E-@Zr)lS^KGdd_V9FILDQ{@=3y!G-Wm{y191(`mI%bpl6Z)ap0@!`0j7woJIOw1eb$5k2l_N0yPWEM%5z9%t>Zu=OuSv1yPP|Q
})uc)bS4eIClz#ULp#J)+RTamc1Ja8g(xfOzi+55uGtvnFcf(Rn|v}a}>e}=1IalG=)NI-y1PoqblRpjK*=cb9Ge^q@*-ik)}m~#F*M<;$Om08t7j!?u
#tL(AUHxZo$pVdm^vf;*J00!R7%{(6zpk6AN9!rF!Jg`oF7+?E*n;=|zX=Qru%+inz`e1x#pNh97j03y*@#-lew@J>_J|B6#%n7nFMc$X3LT2W@B!pO;
0&n6wpE#ADpA)K>J8y2Q6Gb12cacyAF9<{&aMP}&Z|OA}Eku+eFe_gjo&Lk>ZUVP^2;(bYY<b@9FyG$;);WVA(*_3%pS<Wp}4n=kjp#w>dMx5g7pXc0A
YJD12KaN>`5r1s}*!)#NP9_Qb-Kj_K4@8LqIltFILaYt#<!ibx{-Rk2XaMPCNEBIag@q3}R4tv@Gz7ZXH-tNv=OG;*EhdXpic4~Y}(oVQXon)xERdt#k
3O=Rw%6blog;>6vdUv!n@vewXhm{K|1f<$@i&c&H>ayhzkn^ncA)7g{zOavLxMCzEm933Ug-`lL3kPBXe<}FG>WTeS_*H7*aF4d((OFP-Kgvi_2Y$&0u
wS=Jj5p(=HVR~PR1k^qf}iJ+Sw<n@X(qA3;?(8Zo?~P)X7P%!K;7nr@2%QwPNW&JBP(t?b0DTQFX76^iv=3b7FTdE4I0v7F(a-09{^+GqD%O%gR~S~j7
WG~-F2D#da2c!R|#Kxc<q)Y>h%)OZir9gM$z3#780(pRRhCy$<T}S80tFDGN5)^n0~#3E9;e<V;kwGBmu}Qi7EfRC2kkj78U)`dEMlJ(!&d+sSfEkbD_
?V-PtL$Edbr??nooe!R;zm;BHo$>G4TTTaP!%Q?b@_CSIlhA~+9EN*GxWS&{|&ob$5Wx9Kf^l63xhxN$`)CDp{HOf(O%SMa}%5hg0u>p-<)6e=;<ZU7R
48ZrrJ#m1S9XB!LhVHPCrUXAgkg}M`}s}1*fwxxK?Mg5H!y0Nj*<1g2uB&Z=4C}-W{;~A8IhX(xuC%W02K%euGL1lkNrrX5jgPAb*@Y;sw_HCPDCyFof
KySPgWqFOcXO_$bD{wXmK~D!mplBv2`3`5oV9_yJ2OoQ(xI?aPT3eDB!-RvKk;VR&y^t&0NaBXLC+H$Yq*8v~W>~?|gh&?@0XI4mc#UE4((xl>9d|NXL
5S!49!?RAbd~v(x^{Fc&5&l6SXhyFI;k0w&^n)e{cAB%@T$X&`$*^?0oSM*+DfYVl2Fn&rFZzKIVYWutL~$0eejPmm@VQu)kh+oGl&J3pg3d*)ML`O$M
e?4l5v5S^56n57~E@a(~z#KZ9=VS--adKM(rWqd7R1UsEnbmO0=qLPfDM`7)!F_dSh^kE1W;3kPa{8nA-W?jn8hB^QI_Y2<z`p-9%xYAZJUTH7Y0BfYh
ha+H|Rei%DvjuM2IeAY&hzvP%+FeRW9v`w}HvwQCUBhe(8_4Z(n;A}?)}#aF8zVb&CXAZ!$2Vn}w<{WXU0G)4e$sF@k<I!Gc*kuroBxlE#B9`ZCI<~`B
|f?}xK&6kth`Xt;QxWN6N2)@eykQ^ubB;E(qz8}8rMXk*&4_t4XAAX8h=^$T^_gZA-o8Yc2#EWbKo$2^u(T715EP<)B%_$<iqtwb1!-D2xn_G6Z4{Od(
+CB3ZhA2&#HxuwE>zlL~B{zd6{PobD!>G;kzrl^_MT{hHmyrQ(*KjXUh3Wbq%|DD-x?NuH>NNUNM}%w3T$1!pKCWRUdR%`-2<!0h26XR=@&?ogQc<w0U
8}g3_>Q0S`VnD)K?k=`mBX`wsuyFhNHEwXfq7a3EE{o*S$Zs|sBD+0WqF@gL7dS)1TC0B2I6IZj&zhn7s3;s>G{sd{%20aH~Vp0UrHPaMh<7@262EH$P
7I9?jCuhGbfr7iXA7SFefF>q0kT4l>s-Zh1I?@7i(INf<2y;IeJx5DT*oO*nJFCg!t(C&%t{Ck=P8HQcW~3K@7TFw9dr43j7o%98jhLQu7rEq-UIkg7W
icKL$@sF>+;F>EoO`C8bnB`U(ulwo&v0WE5mCgZ=VZWa?4Ugn!(2Imm#C7jcboYrkW(gb>cVuI;>>HCGxcKTocDyGzc6(l$R^J%)Mj7N;86=9FcE7RlO
m<a0QK<#TCs4II*>=I@qR;q19H&usw~hE$|N8PrY2No6Lhh0=-UP{kLTW6f6z`6!4th|Kwst`b5LC8w)S_x`6?06#g$uvhh>`?U-eUXJi+Rxi2r9OqKs
aLn4O$8R2WkebGF>!_;rDn(4qN8cI%wvN91;kp%al{m>s=#@IGNGW<8|GyyE>D3<ChP4fqL_n^yJ7Bfra>g7xVC^A!z-nM5UM_PP1_QQjgA{*&AuW<3K
k;<D&LdIe0me>bMsZ)gq3&0nAHt>E`PB=G-ZS%JZ`f_PCt*kq?S2CBc}JkR(1CDur1a2bf^jE3SUSQaezQ=!u~a0u#2Xdc<mKOctQ&t>Jq_PnsY>)cSk
w0cqS@hvCb+~EN@?#_Ae-I(xup>HhgOxW^2_}zhRa6<yB&Y}g5C~*09rZ~1x8QSv%nd>lsnaOoaEYV8~y1c^wM5t>~n}bEXx)|C8l2`017f8eZh8#cv1
fp21eI;%T!zvP|mI$Hj=a|poK*LNp@-<%_n1<6k`%EGaW*fHyZ`&Obj%>vMJv9_(*#b#|Zb0Aa*;N?r>^Y18DcAaZS-e;Ke&2fQ8v2oSrOqO&LNf%-Hy
)O&_G#Wy=X03K=i3KEvmgq@ruTPJn#%l1<|C5z9ArdCx6&#XSvY+dj#}8LefD0fvrd_(s@XJQZBUP$-NnhNzw4`?WX50UG!GOwTZ&^zinbDaef49H+B-
Tue7v4=hjT%FY|cUJQ}i#K5j~L9Wu65Vk+G0tq|#iK3w(W^`dH#|`XkS`!JeE?_sXzGiBAzazLuw}ya;Xl56<E6T|!JLP(E6nA?*oJMf#Xk>n5;Tm^O_
#XqIxMHOs%og)((WK(vFjM4nyCQvxft*yLux?Ol%A?i7?3gbwXeZmo5UOf5!tAXxwWtx?2l)Q@hQLPDoN{dmY-wTl-u#S*C%s)L1;exjw_`U0jYsx(|G
WBkI=WDyLnR&XrLEWs!^C|7Uoif_ba@+&iLJjuvPC59<jLgB3&{^N8vVn|wwYFIs3{?%Td|mz{=0cz-($gcgE~GM@n!7qu~pg3LX$6S5Hpu!uh{bTE?R
J>{+6DZ%{CEFA?MfHL@sq{Q&Q3qQAw%hHSyAooQkTPRgG&4Nd&%+$xSJqH<<g0?GVhxbP2BAO9elnp}52OC#o*v=UPvP6p|s`@HcY53txkY*||hvFhEw
VD89Vx)61C$B)<#|lcc1PQd3Qzwf<q0oXB`}ACz3zeXfrRBO+?ZQR?pA8nhDGQOdWWwr^V#3S=Z2*$JlS*$AYFHpk^XJo|9<(O|HHSRI_u7cA3)VXfnj
Wx;EsxNG+7k{30DR<c^-BZ=H9YWDk@f72~EB_w=|n7&{O#PH<^&I4UOINEf)+R)~as5SwTpIjxcs0`H62WMN(aEU97rBzO3`M4x5EdjkXsu`UvbSEa<>
{MeC#l?iq*M(M*{m%72A*C#at0Oj53|gvNQeUVMN|`mcQ5Jpv<6wW~a75;X0kleDLcHC{SEDI=NzR(N1<Eo-IFlW?)l#%rv*v*55S5gnKE7oi$#}%CD-
66#?}U~BWx2(jG`KTZ8_SmkQq!jGAY3UXP}<Z2dE0<d@U3Cy45#Cw4$MLL-=<iQ*~*9(hF|lXXSbf4+q&s^ajajJ-nyzbz5j^+^lcX2u;Laga{uC50bZ
-pl>z&Fc9ykCNW`OD_?;75h$&u^%FAym$`_^gCvqnv4qeU9tJ}HMh_KOnsS0b`Vo_`4i{I=@!RwBi5FoH)#+vJe@+ObfnP{{}{&(oWid>`M#L1II;Ve4
wY!lrT$ebc!+-&-(8r-s#4j%2WuAMPHH?aRY)p4fNG<w<#fs7TD+M=^sk_nfW(Kd%1Q=${Wx-5NwTgo>xg<0~gQ=ef>)LwqYztpO)bPp1hTmO1^tqtK@
AeqJ;Y7Fz1{phclhIz127fm%_@pBv?RscZEd=e}`ClD`=V<^ac%={hRKtO@NUZPy~P{E(-rri0(=&O`JYmxy);C(+Ce!4)?8ROcke2nsf1&{prSJ;?_3
$m-6ivBL%?mv=8LbYt$9UDL$^*6~%6z>nlD>kQ!aV`|wFFA<0dYqb&V;xpr8y&%D`JFw<iK<bx+ny0LlMXvg=DC%=v!+|nD%D6^2+6K+(zE5aOp=d)zH
36{lo)Z>+twIdD41)a>Uky|@YN9<G<XL-V&$Zs$TMO}C!|rUb2fNmZHYK~tTiq2`W>(%1?jm0HIOzlC8w`*5slJKz}mTR=1}}j$9TLD`+4}m;Y*8MbGZ
%NdTl2DoBd-_h|@o!h4EmLxUIxU7=P?NH}$sMd7?~N2crA52@M?;$M6%jM6FSSO#Hy4P3V$NPe6*nm7Ml&2{JciWUT?HY#g6Qtyh-{izMI@z&y<^E}Xg
Ohh*?^fK23vXI^@fLryv7X5O9H@Qwd%-qfn~)pSm=cnv;Q5~4Tu901q{$*u1Fwa4eb^rmowx$LJ*d#gOhsDU8C;qJQJ&uXATcvv-)?i7@-_KWERB(t0B
aTEC1BSA0fVKv9`X@m2IZb6i>Z&6?uPg%60Qf(4s(653r$nBM>G_Xw*t{k+*mn^9x?6vWTg==<%J_^59*;^mW+|9C6%+#E27Sy}jfOhLKa@e*jN?cA34
z^E|b}({w@>+4;!qvy62E%$8!du0Fpw<H6Bv0jYE@ia{k{ocHj*3ZOuue)XBGw1ne0b6I?pZpDn6mL9!A&91LjhkcFefA~6g*K>Gt-(UKO4gU^br`~EX
U$*00HoW0k6~t2Ja~`vBYQl0ssI200dcD
"""


if __name__ == '__main__':
    unittest.main()
