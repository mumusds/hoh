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
    'proxy-calls.jsonl': (31404, 'ec5beeed50e6a6dc60c1cf3f957c078cfcd50cd2f2dd165cdb74ccea99533308'),
    'proxy-c2h.bin': (1618, 'a8a25d5e47f2939f31dc4feab239a71b4b818fef4faa99a9a309564ef65c922c'),
    'proxy-h2c.bin': (17409, 'fb849f5d0fa49eec0020ad31562e09e079e74b9564c3a77958b3f9e5b85c581e'),
    'proxy.jsonl': (10986, 'a733be770ef1d305a0a72c8119f5d6820d380473e4d88ad9cdae71dfc80585f8'),
    'driver-calls.jsonl': (17225, 'c0059c6e03156b442e779e855d7aedab2c7aed57931a568487603fadacf9d0da'),
    'driver-pty.bin': (4512, '2c1c9037313ea70ea23f54fdf515922c8230eb4633b9f67e04324347a8729b31'),
    'driver-plan.json': (82, 'ab73f6f703b3d6b40ca76ae630700f9dc21314aa149070701c776a322f66dc9c'),
    'driver.jsonl': (3276, '2d6ee6ea1f9d68e33c058e7ca9b97cc201a1a9a1ba4c9531b6545e4a3485b548'),
    'replay.json': (28246, '8640157ea704f1fb9f07dafe4834dcf084167115023c723b9cf5bd7654702070'),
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
        self.assertEqual([s['latency_ns'] for s in got['samples']], [6924515, 4736044])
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
{Wp48S^xk9=GL@E0stWa8~^|S5YJf5;lM>bg<SwWh=}4hD4i3;CAl8W8;C&jF!xh?q?-0U<L1Ytf#ku7ATjK=nA=rVI{Gr@jls^dQdh=}Q9?dTXppYu*
eg_cjq+^!Oed54(FU-Z<5rMC8q>{c9r#<|8LEOJ*XLb+Zo{!WNbSao7;p-{Jg9LZ!CP8o=rT=pKp&yx%xA?OpxMr%vCRwI!u4roXW2{AT;AUPs!8Gp04
x@~pI^ZlHUXb+19a)BHu!u9H$^gA6f`6MhnW#K=Mmr!1*qM7c=xw&>0nqFq28une%PFLg60uUZ(IVUi%o=elg0Miak#|qf`<7<MZL$J8VEPIm1f~C6a>
^1M^|_VBu6PkSVq8MjJQ5kBsNAp262}$Dr4(f_SbakINt!l(?AKk62Q!WGhl8Ceo-)Yqx(0h2xYCaLX7R<d5T(uCglbHjv}E2ma%<za1lQmlm!%IR$q_
Uvik!@2_8)5-MR58KoM<BgMHl1aMw&`arahM6!sTRN(uIE6Ac$R@S(Z*{0C0*=%8wTE#V+mI<9$qD;|p+DSzx_!st>LC6onxknGO1Gu!-^@_(HY{NIvk
uDdZFSicU|ZP=A!@gN3dkyj)8w<^?E)_0ZU2}6U<%0iQB(Elg^hWI1rKrP{|b-I&d7wl=6_=2!YKftNwK@jLzmIj2AnCT*%-Nf||acfB~zdyp(RTCUA$
?+yRQdMeGPHCza!8$(93nogJ=XBxwY9wv=?mD<{<VVDp^HYgF!U_{cz`yg8A72X@-f2gF=~P_V%nQ)ItK(L)kjh_}L?xt|7gdkGlNsJuUFecS^KaZxtE
_Vp080!Jj~d8#>eIkOh{X=lt&x<C!k4l2OqOy$cdn}EXy>Ik>NXhN*1d&PgG=6Nrwm<~8pr43%D62KYuIFrsHq$3?WgE((doXToQ1B5=`W$e^;98WqwS
AiWIIT@F2LIqmUcFx-d4dq*5-+C*^-w4dPK|4Rfl*}b)s23nA#c9IT>+riI*%TFZPndwi*h-AUJ%e@+*gh!o%0g*I{_11!6aC+k7%0#$%sKbp*fO+upf
z6VN}0kCV;IrX0w4eE84z#X37ik|6#4s<7Jvp8UZ?l||UvSZ=-K)kIS8lT?(w2%{}o*T|9V7a1i>4WD9M@s)0jU6duOkz^);+aBPF(1!_n`)9>aPFc2f
!1lWpdyI*6Ih$n6?3XFop#r#&iR{x*9r{by&ay})Dn0|Pk3apFr86?r?Pr1jcw(#gclFD}Ss+0N!4y!Z^zctPWr%)JUo7l-<|<nN6)qEamX}t>(qjL#m
JdEwt<f3ostA%u_sjCPQ}<(RXn*z$9<E$YFu9C0j>lvF0fjl1%1uZsm-KOoD!ikDN}qot7)|E78}zMlnh>2h-Ye4ooK&6KcN1=-umNz5&k>1h5R~9;LL
+V1?}fh&$^UfMAvY!BrFJc{q=PGnGJ!3Cf1b8JBxlbypJY*LE?buy1?XK7?zAAD#JcIYD8bbs(2WRuH=XA!xx!(Rsq|?VL>+1T-K_3U2*VSIRD}rjgSj
>nRB-sLdI71-h&<JbnBjbHF-B^3<YYP`rF(w_<I^6rX9wN@)Vl((>;!{eO)Q+8_Ds;4X0i>y#-G4<+e+v3yKNq=k8CQA2p9<CuxxV+GkM%e*XQ3W3ZgQ
A_6{tIs!8S$70Ri{_oki|X5>>Vhdzw$j`;wun{_C4O-qblkd`-Y7-lG<&hw6}Vi(;NqpZjvcP3Q3Hklyk=B_SiQg#&T=-FF~f~=z3bYSpJ?EEst3iY+k
75G1#X+Z`NxRxGz%sQ=we7*>YO<AEmJN6Hki1KL73;cuLi6rcGNe)i08s!$nns~Mmds3MEfHyQ1%YfrB3?1yR%n>PxfogbhPO0u_X&=!pC=jI@x2nJu&
!yeQQzhv>sFHBEm949p45E#La#)xmWJVeAeFPFjM~^$r{RKRB`l(a)c;MiVS6Ddq4^S-TC*vv1MefO0wsiS^(;@T*ICc2@5YA4PqX<(amg%zb&BKy36f
~>5*KhWs8*VFhA?@_iqF*SeK!}g)fb%&Q<wZ?hC92Fl=CC&Hz1}KJH;*M+T~75yQVr9uehY+M<Bi}3f66b>19m36oo1APS~LeDf+_FBM;)apCCjz(0%x
*JK=BH1xEy3(cMkPLJSU~%H?^Tp7<&(}G&qDRbF$RCMJmx3g@8BKkkU})$fIO{@QQ+$0IrARA|UeXIH=lR>Rw>jZ0UZJVStaF9`^(XD47;*Rd;D(Q`|H
QXZ<Zu4ZQp1ny!~c$I~WFOp`U^)L;*Hbf+%H(p<Y%UHo2Ds++>9;!df<20<{mf5t{9ZdT6oVhJUR1G(SbG$R;eHCA5+cw$pQFz@v1V<S-|gx-H;_aLDr
vA25uKyhod13oolOGU)6Rkli=Ci}aV$2#*<$3V#2#F=-%&6A7-^Oc6>BD?L9WRBB5;3(tbNsA-YYH=RCr-Ig#N+t75Qw640RRyl_SC+m~i`d;M%W4!|L
-%j%4<}$UN{lO=jz!O-MD`A~_Pqlmp<TzSaSEU?t(fJbV*<rQl};od(P^Sk98?va;=CdYZ~1D;G=nQ(gmj%16gA0?mbQv{qsqP2+mblsiUBPSu;4cfDp
OlzVB0mm)D=RBmlQUM(X(*N|6C+!fa+(nMIupi6<7<^@M!)M4_=dbKN_?$uW$Prd_4F?3MA=VX%v@<{)10;7g375b1O({7D1X~t>YdYYC<8Fwg||61&m
<g#1PETag@?lF4Vn0R}zKNYH>4Fw~-YmL3)|uH;ge$7T^MB@F`D6K+c%<5z&`;BfyJo1m4Esm|d>wG?U3n+)+mRJ_!npzK};OaK||;#K@mUgtRAbBj4{
CED-sV@}=BNWAHeQX%A=qLu@(-ruzw*Qxf`Q-1EC`E6)qJPdTq_^HiNECqz1V4c&V3)dyTdn7%w;+~KN^ruCz_F-shbBy#Qral%UeV1i-aG*Q$LM)Bpm
lQ8dWb()#cm%W#==_mJEebO;aEpG*+BM~Ut8QVGmv{SnsH(IB-1DRCB2_$$hpwrE=J2E~!DP;%7#cMlUfgaixKs!HFbBa4C5V_~qr095kOYcnZn!$QF7
^_G^T_hv_|4nwiVg!*4>2c?ng`A<cY$|Q)FDT+G+#WmJ;^cT3uY!VIqnV|XNni{Q<X9J+x(?X$6GJndp9Gi0axlhm8EG;U^a*y|M)yZ$wpg4wMNV4t9$
_|ptFZnKy&h`xtzyEdkNQmsfWQia*=AnXQ$5I(io=|2sElZ(Lt$hE=L!YR@S|l|lndz6vBvrTiy%Po82m=~)DS$^m7DeU%O`D@rup>cEw(45;H<;izy2
K93~dND+Ntk1Wh@@3{8f6CT20w^nArdy+}85!4!T8AP`KwX%yVs*u)A-l3eVXyqsd%SN=wT2xGmi++%sgt(9{w2;4k+#ha=fteeo~@K8w{hTeJeSJ6fC
rnLq*v(+E(G)btT{P`$@&=fK)V{&-ut1MX%`-nvZUr-M_x!AQ9ng*yWo-O{m=l=@y%a_2{DfNTeq2*n3B^_eE3UDIh9XaK~DsJKM>VN8PLGJ8?r_Zh8;
8bpM<Whl!2unFS!g9;D4z^9Tr`hpfAGCE=o-|fxqKqoqjw%+M9JepG<?TJ&_%&2qo_TdSGx|aoAtDN&c6WDk{_wEc;#@S_*EMI{<2L{8Dmo4$L686{8s
wGOlT}J@nHP5GcveDy_plv}fshR*se5RWbyg~cP2AZmC(&b=+lmLn_nF(G#U)xE?GS=<79o3g}2$9{Lsdpuno1`ieg_PTrbP9Lxp3drku80fNn_rb`OG
2!{X|r4qUzFLfu@k`(68X;T4CSs0xslNIIu&63Do{)hiI4$u-GqzBpMTqPaNZsi=8Y+c1%`rW?6c`MV#Ag846c|;&emDcxQ5O;FWL;*@{Z2H)a#&pKT$
+YA%~(cnK34bEd(&jSRRu{ju?fi0y)3`O%;-YMD=$3=`TiVT%MN{<_s)+stcU3XGFm~eq{={@b!>Les7>P?O`_;n4ExU{Yx3%Cdjdhwdbvz_dCVW<%5x
Ebqq3^jwZrSHQX2fNtI|78bIuj;<_caW@_e93>wI&^|Sbo?hx)~a*YA870t&n#nIoIYRgbxV@4px*11qVk)iO?Nr)IQwszg!_0te??-d0JM`C$c63Jt=
dVRRWa=|?oqp%L2d%e2R%*q+H(_mDExGn+}g~?}8uO=@0v_LlCTOmbjO?~Li*5y5uj3MsRym&}@P~h0uAOi>CT<Itt2s$NrjO=3-C($?PvE4)0Ap1)r)
*x9Gy**3tE9U+9_Ena=P}joso^LWxvu}_dAoLRBot~v2(R(LG7x8j>A<NO<Fe;8CDc;jEqpPdW{B=~{6krb>a3kfi6pL>DVIG-BL$SmGWnF@gwkl4l#G
BzMn@~jJe&g{D*K|NgBDv^>%hnhDRP^X~#4x+Yh?6p|`#vgP)5mwPx<w9hh}^d_^S%f#oi=g9z^osvO5tQ8p(bBf;A|75L29~qHDs*KsmblI<18o9(Rg
}zZWW*+lu_ir15?g>bFZB?LGFV<bDl~M2EMvHIdmUvggQAQZYpIo7fiHtkWAB~yT^Aukw?%V<pII2{XAnRe;Y5wVf-qa3S1m*i!Jp@S>2&Js$rI6a}gW
VI#-w`Vt(ktFacy-X~#+`rB!%1mTj-Os!bud^(j^@<c?O9HnOQm9pOH{(GZRyok7Y&^O1RSzQ0>Nq%~$)6D5(J<JCo?RHH56l7OCe%(P2cB-TQM`wf+O
J5lmb)l0((%d@JE$_!DEhnK1$#6)>+44QWfz}Wv(NFUVoBL}1D^HZ7g>pb{gf(8#|uozsb(*OQjKA7?1%Q8$~dxr3}jMw3Bm;g2|)Ot@I9RpQi$S9i>Z
OB@8F1!c`K|EEW9|<wNCV%c-VR2|S*Ob?5B8YOozP9!0fa+K+O5Ooo-p?tITd+9F(OeI>%drGvl8vKnC<C!K;c({w9{c{GMH}PzTcK896~pA=t`ekHT#
%iLbdIXWOsTPUaU(doJ@(Ikd)Hrv*dLCzIiF|qg?e$$>GMP=dq`dRd80qNrd1)z#oXd!;Sakp+ytI7z_cI@3@x<^O}j_>yrHtAVK0(kXJebmZ-96+oH^
{YK{z4~P8K1ee7OE@3ejm`ONEO5<QsXy&f~oHt(dq*{8JIc9z2L%4B73Vtz~H5Lt}_fH^XfkI>l$7=GG|<u&%9uk5<BNj>#C*$r)U3(><%2+Yao8=;d2
%a#Zav_<*_<W{>VoiDiNhG|!*R??xPqdAq|P1K5Ozvv{aoCJcrh@6O3!YEkCyX#@A$e0-OJ9uX#{A2Fc|?l|DJ%#Maq$>@Q|H0Du#hxsp22RT3JME3H3
8W8mxJ2yfPa;!4oeyx;ZffuA%<IQ>wUpCM_(EA|0^X{UM?10oTb~OA|PlY*r_c;%a$uC!aYe}54^RO>kdyA?;(8gq^H|0McgPZ&vL5Qa^>$Pl;YWD`df
2yRL2CK2@Mh+{Pn4hwQ3h|Ke`FyEjzJq1&S8;n0>tr)m_I}PgQ}oNZf1SQOB0G1pf94r7k!KDvpB|VEea@w;gFz$1sGPZ4s?G};u+2<+(e_nPQ&Ns#1$
yTC>rcv>mu`?F2x6dbLc2~;MM?Ldp+$Tvu&l0wqBVsKl8#8vPfCu0yP%RUr>g-3-ehE@br<$8PQAFCl`zjctPqbyk0L3oz#)`#>u#@TL(ZK+aS?lriQg
B$kC>{XImX{3vgY9V9*I)@@yD0pxZ(OO*hfHh)EGgvyXu3P72UJ-X7G*KW^9>**Ll#gC+^Spxf1v;37!eiH&Y0CCR%}2Bp#|-L@++l+eXyNd|_WLGZJ$
#!r0R4=2F)pok_`yp2rgv<K7ZkKuVhVf{wbcS^1c;!7YHBA1BZXF3n3fDC0N?`b*|^X=`;-6*rej#b)gjahM`=(~ncybCLfDQj9kx`6pMYkj|p(%j}=k
hEs^rTJpR50XB_xmU$*_l}EpW^hKHL=I2Zuwi^nqus3$X@eD;1Ab0%tfJzf%?Ez8s(nAQR@JMEz6CQUOl*&*sZi4c6PV#lZ*)h_+hbl~t6)e5nk-#LI)
)Dg}K=(@9hSyD2xg1<7c!eQOi{S@zUiN@ZzI$)Tur{S44y8Bjt;A=X+7zOPJl>Wr6<Wr4<w%qe9Mq05Y!X?y8+$p5X@tksYk>$)%(J_9Zur9g_n;6=cr
U#XU0N4di-NschjnkD`j585NDHC8GvHhx!ls_Zh-)b<oO)tbp#`U*m$$~R6`3<!+92`{0yOKdoJM^Q*U;6~>IR{31_8lc|1BUhEOL5&Md5|aui8UnGxm
$ci7e-2sc5%yErJrt{Ins2wa6dD-1B_Lk32_EUSWyP#*IW2>=$>x`nTbtFqL(YF3b6FUX>H5G_mc^3gK5Thm0wQ^^{ilHc4SLcS3~fIZk0R+k)+4Tn|i
oq$Vm%GJTE^D~**ff1QeI?qo2?rD3}I`x6F~kI`w_vHLnrpBE@B4ndvE1bIPlzZk9KW<9;9P622CbiGFH6K)Z%&J8;BGwq?x5nwQ018NYLf$b~I4Ei~*
<2enlg+Pv6d?}sUkd|m+M;CbSObkvuM*XOZ*X$S9>j4e0Eqb$<YE6YOI<y?C_(ewBxLD!*8vPT7M?DD#d_`f8GMUp_9RQq_<~<ps6x{6*yWTJDs@DU=p
U@SGhH=E4O0xc7Q}6ZS^^&L1f#@45(<9xNk6CF)SdEmN5sGxM_?_6~0eXJ-FKgL&fXkr03O&LSTs<Bs(5Sw{EW={Em9zRPeEDp<=}$_=oNXoj#%Rjm5@
k^Fw)3G_utxUVlWt`5{6f~$Y;G9@?R~7lM-aKQYhD*Lq&LP*flJ%^bqF)GP0rCULys4`{4~VemfBiLuf&r^#Q!e9`C-sAG@M&QpQyiLgu<=a#kJG8U+(
(LW+%;n<z+e9*Wh#~Wo#}k1vX$Rq(%$`IAN-4ZyGJl*sExIg4VCHdUM~SQ3ShZ0PV;84UL-F&qQh!rPJCv0K+2n%+}i`vXU>tqcC!G6YOwc1QzrEot88
RyM>j*c+99wl<xJBboIH~m)DY^(VctsQWu77w4vg671{JhNAeN%XSHU}kdUwVaWRhxo#KZ?tQ1TorV((CI*<Xzx-6qC=!R()VKx--MBj9T#DB`Zt7^o9
0y)-r)az?4GQQW=RNe#$(0V&<Iix#32KK)8Jq_V-FM$t0PT0F$;~qSX!8reZzMkZBs;XF!KC4h{oK>q8Vl}LQKs&`^l^!%KtsoT)=x8A{H>hpI+-ESbr
u1~87}1~!lP~i2rqnf|y+QjDyVcCbi;&OtOr9`4M#_S{1t4Sy1VpM1wM~Ti*e3w@ToGF7j>b0qQ0F{b1)^2DFeWc1?$;sz2lEDYwaHB?I?Y}7n$1kZ|H
XQ+56gS0wub+%>LUj1AM7E?96X+Xnt&;C-b;S!-xIrJLR_hWV?H)4kL1oqI?1Cb*}+7=_a(s<>P&K+K8$2y)exo?EeTbEOwDn_x)mt-HVdNx&cM*{y%-
+>OX4uX6hdmn(tNG^_S>arA;&rW`4g=H(6g!rRQu_Sr^&&@rsHsUDyIgd>h<RvpPg+tF8jpe{RsQ_kiarkR4OM=ab4&}lk+coSpm#{ZF+9-3Witkq|#^
W^uo;%H=Fb!YoWG@v?5<?G2J3lf94QE!CCTBHU^`=i^LqIUePD$>u7e`U3#5>F*}U;=cF1FiUf!RNPpfJO|9Er1jPV#(X2FLY-`Z6l;VM<qF7VcQvpnb
D%rYwq5=||kMDvABgDBg_b8(BW}eb$&g$T~@6J(aElfgpNKVYI)PleCtZ~=Z2xsY>XA8@10`Ag7F8U}y@2kfcWn_{f;0v#mcdNz-uXaC&+%1U^N-3p{p
fJ^{WYAx(bJ#AR2FsHc4?YwoV5w>^HH|u<LBn0r3BjAr3`tx2ejp!4+Kr#1*?TcMYjBN@TW=b%J?;4#7NqT&^ekw~l1tg#yAwvHTk2SG3Du`N4xae#Cs
n!_Q9Hmi{@6~qzFxrNrS5c7IM5o`Zn$f#0bMgOcG02s`5V4%Tamac?$B!dTq&Rg?)ah{Y_VUGdex`}H^9&6V_9WDmDe1>I^Age<4{LH;La#RXux%-B;Y
e%hOpIXXj0RNh!l<jDVXj3%-Z%&m|n>a{y37CmVJwFlIUT1^eh`vf?N2rKHb@(9|R>uuKMGLhPgIK*UIR$%V*{Z==v2+M)TJ^u$LJ;aveadC8waqMT1y
_FXt-=%eRL9s3&US4c~RdLjR@+_Ua=BN-h)AT!S<A@K}4m`{;G3I>DQbbPAQEc0xrDi4Pm3M}1G|e5akz0VLXJI<*>Mczh|zR9#^r9@5ZPI!vtFaeKFe
FMve`0gMB4me0QYA{vCex^Uhd;saV8(-N3s>%+-`Hn&LX*&Iv0iN-sq3}#)R?tuWBcIi~qf1|Z2rkvz>LCN38+A^JmMd@RI6|TzT9%;M13G5g5H00H!N
@WN;-OPXy@{xQF2o++Cl5^iO|05ZbNq+fp7}(&SuHn#(p%y30{A_XG6)1I<Y0j<<#s0PD4v-xP_Rc`MO|6f;^MBp0!3!Z-j2}TTV&Uf;6d_^$TSD&Vdt
H@P$fB$5Ufc{U4p24#-E)yG&!8Ttuy3r+SYrA1*%k2XlcBVZ|3LF9Hmr9Xw(f&U?4$<$1WC>}@WxnhF4H3god#aprMr6IENB||-k93aD)ZU(#B1i*H29
}+EOfqYpqSs+)*!)kT57y_S+NzR#RyN3K2gd2jru+NHJ;S}2Z-k<3c)I2O{R#W4g47*y5vIV+En?_xh<hu2JbP!T*-|gth=zwZjyXnh?tz(rfCBtyBPR
+r@UY^M`Q$d5w>K7HFO@-jy1VX2xTIHH+1@sV5=n5)4^s(9YWpJ%4o?}Hk_tg4Z)Ew?)e?-AU=|zP3jv70z;2(oe><^rK1GC9!SL)u>G((@_A&f3Z$r#
6@H;x0aPZcjmHRPTDyX`tqVCj39k#kz{AT1ebyuCNI0zPJvt2}O`kj8Y$ytFAgn#QuzTVEA<cv6s#Zn27sIacW6y_54hY~-X@yv0irPa>x;oi4tIz9<F
rwT8Y3Qt!(f_M$v7-R#hF&;_FR%oV#X5<)>@RW}c4aI{dH#%D#^c?qF{x-@Jw#2;83J{f;b+~gVC-=ng&6Bi*rNjpjFL~xQGgSO1Yp-nSl{Swh5_jo2_
u)2&_`L(WF#iRlf2AA{(BSpsK9S*%WLI{IwYQbNrV~I@{^M?a<))FsuVH6f}hO?ZF}K%+%gq!KUN7;IlzFr-Fi2Zv-dhmRQn2)0$NzFaPtBGU0oQ7?s{
N8ZQTY^VaijHV~4{knKbx*NHU1yRfiC7o)%?yiw_Ghq;TL8(Q1hJ$QizO=VtVTG;H@pofCl{n$hse^r^PmIX>pO;ONIE1b~Rdbwl1i^#~BV<=~7zI`Uq
W$W|5f$woK<v@_+h)`_pTMUwEqQr7>4YhF-}G)9Z#;wn6xb7N3}xmIs1QQ}vD6GMpGWMw~!YplJ7F5y2O^#pM=zyfPkiz<Y7lcSpTnF~ebsi6~H<C9tr
*L+xo6!`fK<9%4YB>ya8qpp=ts87~UZ~vZ8HK&HLAj$q=8JNr6Q5*^2c&H}<E&`Qd1ufczf)CQ6B6?9+d;~IJ7x~{5-&flu1&>TE&E7iwS4Jpfzq)ebu
%hrjWRYs!o8B8#u#r$d+XK*r1mWokT%AI8P?yT*j-tQcgXKL9to{DhpRvL(7HU4eajHV~r=quQG${pQ6dM|tKj$7>1*JM-h=b|vukASibNq!0Rpa^nLz
><_ZDvZXy#Nj251Q4Zm(m}5Sb{*L0qR|b{~Q59uix%}E|#Ubo68aWOB<y-Buu1-IV0YXJno9^1sE&uxpGLqeP%-1@9V%_50!O}uf_lG?FysQFl?iO-g1
4FwKES2H>tVIv+WNIyjwKFUZc$9bq4HM2B-DQ%o;Oq-E3Gsi^4PGiY`0s-WO!byj=@{xALY1B}=6?KFMQVa196!R1!InghN5VYug@I&J~Y~&;*Wdmm@w
f@;^HCNi7RbMoVO~B?5t&D#d^~R<%}94N7*`UKpIh7B2TSc^uf2b_DZ?PH;KwrOAxvFe1}O<>YeLDPg)QPDtkc^WYy^YlUQydv>y(4J*T7K8inc#y0E{
z7X)<6FSzf>{(60i;2RKclF}tV9hVx8$ZPnvdQ#ix~OoR4fCyfg2uKnEbV6i=&@+!q3=)l>&0`ho|`X6Xg#);IsE0Y#vMeRac#VC^zo!0_R<@ZwRxthF
@2_V0>G>R=Gsgcf!6@&>ppW{fQlj!O6hY#Do4C2^TC4~G1q=ifoZ$rB?c<5ms$g*U7+=y8v;AODu0`$YvhJC+YMDKo3k!BUYYZ8drQL2%=ud?bI_>kE6
I!xaRn0WaY=n!pZdypv&sPj@Ua2Sznl&)57j6?YC5uD;9U@S#E`b2$xLyeBsPisj4dkd02Dqgpq%(TN~pTNmp+7vMIRQ*KMh6BV7;>lq62Hy3f}6j)Tp
NnpGIISone1Vyyy5+;k&uIu0308sMtE&%Cm*ih)sh&Da5fjr}{>;O*hQN;1m`n<n)fLYL#%#Qxhw=88BMdz5HUk0hDiaK-Dr&uHj5q(4?L2HQ^kr9u{s
#nYl~X`_+2YKbgtRt#HN|cVH!9z0bHd;r%x@;Z+U=?vD5N|8}2WIRtrT1&ErHxSKzTKehoWBXO&iZT+o_)AYt@SQOcy8p#eyO@`Wl)FU9xsKow=Yzg4%
1k{Y6B)ov}N1==}4!`BXQ(n0prOla0_@Np-KH!}MyuN>bh-G?1$fnFNFUo_r{APsb83-PW##Z(Gb^bU6Lqejaa=x_EtN5O`klj_*!Dy?H`QUlz8td`s&
xp%f#8=BhH~rwAeCkrT)<uzfD&tb+j~f{RbS#aY+LP+=rYE<$2*mhk0iG>a-6Tt^6L74e9(e>tlsre@kul48dg1*4TB-NbFM1_Qf#-jBpYY&wZXRdovB
LhuvUK7I7q9+dsuUhlS1HFw65V|hGI{Aolk$NUo5sWZC73}PXZUDb{h?U5z_>~*<=%p%q*8lGJZ<p?NLV9QYPgzy=@V@uof9ezX>AKmqEx9eUe3lu+2u
HJ+~g!<VcXG_g((`Iz;^X8vJ8#g)8+)RDFCb1)JohRd+HAwrw1l<GrJpiyk!g^M?Gtw3y{s=zNM~=!W-f*Nj8wN3M^FAGGPi1W{r|*vlB{MHl_>y1Fex
tb`35AG0uvPUaVH9FD9o$Td>-6rI4#}87&y&69jKB6!NA2go-PJLEbvxn!BE7ae@=4u8_Ki`|SzmI%Wn&-5CG?q5JEvh4g-R{lZC8|0x^`6WFt7uanQe
VHrjFha-5idHUt|GaZkcK+vhbHEdGS44@34>6v7dky<45{^gU%2`m^5yyPvyWO7M}O4Yn&J6u4A1Hu{Z%|A&~n^Q|*vh*+%j`_WUS?}SrjkjCSKF2TR$
c+d;d}0X%Ef~eVpMc;M_9Wlu$odO165OQj@|!uqzZ41MP_7X*#8Z5KCn#nEmQKTXn%0MG!WG`Vs0!kVOc9wsIWJ~Eq1&;@zcf(`X3-PZ4%&T@$gMmPP8
VG1*&ZCRQh2^ba}~-esH3^4cUZApgkZ`rqjud4*6}SB@>LiyF<;noe`;`Lmxv30FRUeq1g5yk@CF6oeqLUL3CR52{j^N$Q0o5zdO=k%C~9cm(4GgIWq+
o*sjB%@*vHtlb!jN%-V!hx>iJLAuN}1cUE7-7_y}1^*ZUnxp=Jo~bm2_WdiN`}As#uXp)zh5=<4RT`We|;uAwa-(V#exB?xN?<Un90S?UXWkt%Yzr(z|
9%GFWwH~ayQZ|K>}kjRp0zV2?o22QU+ioM90V%-GK)YiNdh34%0<L;_$1538}d}BaG$ELMA;=UO+jXRQiV8^R!PLt;?rPj)6GDPTvLD-{59y`F7H-XVv
KO-Cc;oc{?H=V40k3DkhdYnZgPQ>cy+w|rh>}oJ_zSXk8ID)Or8-)M0{QU!6#h_dVRm(!NG6q5j<7^G$$8M#-hc&hrfvcsYVOFOp?L`VtSXr^EQ50B2^
o4Ym`M$+pK)uh!h9EK}n|N9oBRW5m!2b2I@G#hlXnd?l{D)v+2Vii^D|$lKYME{P#a9Efn$fmo_C`R5&L9T8)SKpB2g<THt61k=Oa??Uq6qlbSQCREA`
zRSW<4G;m`P5|4(yY{VRzI)L@<uDs98KlV$q&I60c#nTknK^tTvkd1_DFP6K+6_oYL$u4Edz^@&r8)^ZsKG;($>UKo9w;BO`pkOC&`6dgst~c0-TdA(|
*FKGX1s0O(2jBs9}36(+#jOkXl4?7D-@Y^~ocr`<t5vpieS5(QcuTefP53X_nVz{^7dkIr5kU&E+DiFi~=jzLenwEEZ!T+`H7!i`T1k#P->Ic;wcbL>U
v;i>5@POJUAVwuB<83O#;Sh_t8Sm_YaCr~`{=S8ql)U)UKl}y#dhfqc{PiLHHme0A694z`gl^%T;vYV+7)u14SJ}YV#u@0)X`=tH_91xr$Ih6kEKuCST
SL4e-Q~j2iIU<X)3HQ(TbJpg7?(19VKcohj6SYTU;B!GMLygn4OfA{AS|XNOIAxm~Uw?1+Q$TQ=(4Db;+`e#w5x<bAU$3%0mL?jpt2mJHuod>}qu{;vo
6~Gwx;e4Bq|k>><n(Tr0+=35vo8(lUXAZLZE{|TBr7SmRRi@q_nSzT0XXvR4!@))f?#LR$q&h~*&MT#C5`jg?R|M|>IFnjf*wBZKHqa>LFM3mtDW_M%7
X{~Ni2>U2qT>dwKTqxJuY|<>18QnS<ii=jjI7JJk(wW6Q^=@qeK_W!C`=R)Tfa|mSzV~!DsqmpMiO`q6fQon&#S_iXfuH3e^a%t?hdXzD8#Mu+<)`Aof
dnUaydAh)Na0zi+mOi)|l#tryntENmkF09R|qmkX2VN4rAC#Thl{^NZ5$tqLx$Zhm;}<gLX_6iy&-hGQW2_UC16US|l{`+b_6<pfTNu|2A$$US8dpaE~
AqIIu=VX0|60nWUNCGgM7f#`aH(G$&?A-Sy9v+K7AbdRBvy=|A=W@~5~tD|5SzWwaD0sWsQsZ0f=Z)>^VL$hKUi-JH$OUud<-Lckv_y6<;DIE}glH%CZ
zErCDM=t$I*b;df{y_R{wpu0(t~zRnCY%o_j`AvSejay5)Yl8%l&m9T1E=qShg1SN42Uvo4a%IV#(nwLcKgw2e4=<B5Kuo~2@IaodGtLFg3-RS6-D0m7
2v-dHl=6v)8+%dsEzh%cdd*$Vua{Ag|nBG>2Ut_k>zx74Pn(9SDRAgtu)Igoxg*%<lemRrR_dH56Vv|%n^UZUlghsv1HuBd@XIqEGktrhwg@3d>MqD0q
qFzd|@12v{Nd@q<PQKQzK-tX_%r^--+LK%&_?+0ZAOAMdn3ZV`j$zT_C`T_vf|}Laf2(mG%fq^9ECf1``ye$!~V1zMt87bl3h+CV2xm%z06f^NXEe3x3
%?Otw9eqIbX=Jv(gZrjz1~lY?XmSTbIPc!O~nw%G?=AlsR%&Ulizm`>OfUSXW$ZJ1-&#(kF(w>9?};FPcOG$om|qhDVbiKk2s@%<L>!P8+ZUqA%PYl7#
Bf(_y0j9gpxSExvpsZ2mqDAMjhu}zAZkpj#dKB|Yjo+_1p8oW92+fi71NMhbHz>tAC$?a5NZ@L+7%2d|?^4YsvECO(!z}f8|G+C|IIr@HPHtVmfl2i}T
Yl%K&9xn*!H-1@MP&vN8!adbE=uH<N*d*GU^X9)~@3<V~^R*h<z!FZP59pfp611B4gQ1)!ZY=MC=o|%!?fDH%_2Q9uZ}_k)Wmu6?a18u_K<nEg;4wi|t
s~Em<j@CwNhfaqADdCp%3N4)h3R2r=@%<xNniYMujDccLd%g0t4e(2WQj=uF?lSfzYlwjr=oZ{#BhLCj}(A54`GF_CwQ}V$doxNr`zK-UjAnDlg!P#^r
U>dX8!E=nt~p%^9J?*F0YMp9iRZ{RpgzRyiB0Agj<b?viCH_5kcgrEkb^FA)#T@j-W#)*!_g-VMz;jEKumIaD2OS*+;-WQ5U_zRv{+}_=xyx=CQA=!4(
RyPZ?Fhz14p6t9603IHpWMg6=FoXeolLzv-7N43lV-C{~ZyF5nRbU-zyJ*Tf)zwzIGwI!5TY=aryxhX$}=xHHlV{fUqbg?@v_ylX58&9KB1TGr-U+=j+
DJl8$96X3o2@Psh(dOg;S8&}!-*_T)`{lLHEf(`={Qx8W~R0Z?Dv61j>9p5Psm=Vv}o=uEvN4mGDm1VmtOzXf%V+}emmlp&H>T!M!o3)?ewT@tx45T(I
;bMb=49cVo)Y@5LOXY4eu(@|07$&=H)iM9(a8BgkCbg4>qT<(*R_8&@nbhhKt*^rCP^7uFE8fA7un<&4Q0_o4#2k~tk!A=bU6_N1&`SNVJuAH$YvcUBR
qKR8Yg~cTwRGP|{Rb&Rq5RErrj)3f)+|l9g<>iaR0-J3AY<=f$wGVk&jw~j;;4|0O2KEYJ4-bBX*#9aBTQ7=y|p~0(A`02tmcZs`~-O<qPAu1C~~M!3T
}>KdmGy)0ff!b5ZeTkwxNSxYs)h!I*61kUEaJyR}w`SuEL<-Tug{SOe_0z*fwZN?e+_YJtlxzu6z~O7{#wnqRDANG)}8)zW!%mA37gHbm^2Y-#5jIiBt
zUKb#A`@~j0+r_HSEj4@6A?@%(s#i%hRCI>5PiinTe(ka1EU#S2~sUH3-Z6XBRVTruRwaTGTtkq<(vCq66^~aOW$^%bKPVn-v#v)OBKCBMNds`MHEkp%
zjt?R`F|Cxi?XnGtSTauG=bLs=;`8M(>C_DOe`r^91B#BKl(lsp8{Tf3X;xyc^4KQ;16+&yX?O{E?xd1p4YD6TjItt|X_~|QEN6k3Q{dvG{=J@RtP@I!
8+g}Z=u#m8btL^x;}a2b-g$M0B5I-T{xot%965MY;K7=c#Sk0!zS&7E@EW7FOuZ9@Ai-A&<&Bs$x$&y!MJ=MZH|IvLY{eE~>W+Q2gXI><cd`vb&>}F-&
x3Q6q$@*S`2#~wAPqR&FF1^!aws`FN4eBoj!-V$NY{O^&bdmqzKA`w9&7m<SY^Wn)qx)i^}|j_V>4cr*}cD2CO-paa=I0mjlOX(T-6q|3&a9Yqwvhs4-
^v)uWM1UU#)#b6SD;8>rI$LzAp||$b`>~C*A(|kS}01$;EV$#G}=R9I0vjVYkBrk=~J6f`^or?MSZHUD8K)Nt@BEj5HKtkk0Ax<u%io&gbbtC7AV^&q8
O6o*=iaehL<M*6Hm=VIZPX{AZ~URgb=I2~E@)7wCrKuS4LrrP}~HVx}}s@?IL(vgA5&RQdC#SoY=IPa@Kg%0xxzgdhk6#s4-kYC~hUa4*{C4zP-B7r)+
u+}sRD3DO!=*lY+mxC@RU%;~=$lx{BZYAi;_TvsJ1hUP}DKKud-b!Z;W1bHI%Muhp@e>e~AjrDm4&REF9p6-P(S7w)kc0&GSnY&-N;DcjxhU<87h4a|q
lolGSqA^>KSUSK-B{Jfo$~WLojsW7WUFb&pz(>B`M~>u=Y-*BopQ=;%s@LHdxcyVK#^TD0on=Le2Jq!k(CLm=i~)Q6+z-V#;>3VBR?dmY1H3%`GWQYmd
G_jI^Pv4bkZL3X72g-`;utzy{z5Z1D*3h>FujTcQBbJniI-@K_^|72E(vb=88ZsY2B!@IKusPZSTC%=A0|R$sbxhSA%~ftY!Xt;qr)9xRTQKdh~J$Q?x
*4r23ANaGSS^gQxm()ESu_bHZbRL7<(_X#nnh#tVb@_o&2%)5wn)tS5818HgyMwG8hywlSL(C6jup1_@R30epJ4;)Ks<4*g^DPz$iiz+~zmq2V4S&WrW
FXR)Yh&Z&8*ixpB=kA+=QuS;fQ6^H>pAaId%(^V1$7{bsAak@*pN6&u5f!Gz{mSSyjy`aw284ndXRI{B$`6nQ6&hLMS#R{f#`CM=-;-%CCU79pMPkRn7
yDYV752AZ6`1DPSOZfIXnF^7<^#gCo!f-orQ8u8*iK{3yAG{B*D-rozWX`Tcl5Pz0~(mx@aD3bsv9R8BEB=fk$ymJ%~ji3H%d)wUYi6%%Bp5G5K-y1$E
kOgvOa3+BMsS_nJYfviE&c_x9+puTUUilE-TnV+QBW8WN_hg~T-~@NCIZXfha)4ZQ8R7Q~;_XYhJ_e+VE3p1b7W5Zdd=d6@@yU$Z;<1?k>XshO?v0iCd
6Kat%?euGY;QuD#>IPy37ngPW_MB($yS+l#zpws5<idvF`x)2C%E%Qpia6HT3wU6(_O_z+5coRpXgF8N=4|yEeYp-kkbG~)bQ?trB;Nt#ab^0fX@ZrB6
E?Jr-v^~WgM_h)<^Y2I-5$SKmNSL6Hku-2~09hzgUIWod~eo31D++4-oWhPXus=80CyAZEj3<uoffJr9zmS7tgf;s9<Si@#4_Y|81O^tHH4^u__+!y&|
*5wVs3S9argswHlFxc#<^Gih5H0`mW~8q(pveM<4TaaUgf|rsjBrS3bP%-FawvpMe2pvzH-)8KYP$mS3QX#dxdDR$Y#jKQc+m1Y7Xn=tGT9#EI_3`7W9
zk_llY$ig8=+Xtc14z1H5c&7SM{>%+DaLa+js3uAsj5m1KzEnZTrls6)!g{s&i(h1+iKkEfge}i*9Gm7w`RC=6Y3N}cW@z<juBoT6gU8%|R?e3DtTMy*
D?m1YAG3-?QDst*+9b^WbJD7YWCEF>ot9Y-JEpuZKWA-Si$_~=5!B=j<1cdK`w6PPnpci4?JwpZaO1HOlPO;=zt^o^a)lRLqp2Z*()T%I#KEZrV`rNE>
%@8Lw|zWSv5_U=m;Fo)WDwN}vRq&ra0ovt!{XM1Ri(#&uI2@!W$#7}h#I!G2bxUM0%_31E5r1uiH|B$=*PT#BKkyK&mR=5jw>aVm|-QRz9f_*xkm1^Ri
XeQcyh|e80AREw7cDyJ5l2hRICC-TAUx~aE6MimVL*8{2qBlhUfg7L2+&F(sIS#L~9H>u^RRD0B?9C)UV2cqXFEja$sS^61Q>kx1*87{Q-NpDA0Lmt~Z
115O+MV@G<Bc+<=PWBoIzWj78@j(BX>UQ_LO1T*V_#2Y&NCP{kn;%2|fZa{Ehn0@{Y~%TF(=c9l#syxxrdgmIPUoUazSZ6s%lCP<HLZkrTTfw!C+u;Y`
P5eh~6wnB8cvgMRE49pX?DAoS5Xk{$7pGC}ioha>xlxN?NDfuhYBI*Mqcv@;4%U36{n^gi@uSAKboNd68@F!X(3=gzL+AascTi1wL9OcLILHMe0(#}(%
=F)%Lz`z5JS)CrmJ4_Ml98lyBkrt@=I}S!&q<SGMZ;_uIdbaeyqAJ1o(**WIkmugyjgTu7aL&sKKs`Bqp_&C&`Z&qg_$ys2xurAn^0p0*aRhtId|x1b-
1;5wb^+0eu32|wq$LHc@g!*{RnR;~ezD>UJU84jxdeY><{wvF2=0E$f7f7tU$`~Kv?)EL88EwzSf&)8R!rz8N{sSScs_fesDj=8kA<uOcS`IpAoNb#6{
+GBQ~w0}iR6;=neTN*b$pZ_e}wp!yte^X)9yXJX<D<Y!2!(w{~@cZ$f4BXoPSqO!)y>S;P&l}EdL6a@_jw{0bmIA;%{wsh>hI5NNp%8QM$J;*g$ES%UN
=@@*&L5ascY5wpQ^#aHEE!Cro0WC|>RNtO8SA<y-$9T8N~~7b!LE)e9Kfl*7^7BM<6EvVk}b_U4^#j8+5K=iKXawo6yVfHf{jwDlSh?EtN3paT){Klsx
X-Hx32+g5?q%gqI!$qZLRf(h=j^^>+A7KI9gq~i|PSuuh{hzgs}D<EO1IdRbLh=&(h)HhE;v#gdXynWizu#P1`6?GVZ9--xFyq;_OcpAzr@MrCC1*lDR
O+_eEO<XV(1ZAEUFMV`|75=qr-1RLk%uer(<Mkl7Wdc`F+~yn}`phH%K7Q=~DNux+^0V5XJl7R;41~Io5V(;evJE#hTFz%E>no;K%K8wXwkVThS{QC;6
f05=c3SPs!r9&b@@WyDI#!d@`WROky|e@f^=}J*nblGfEz7>A(TDs%BRDgd0$vrf`y2b%p6#4zM6n5<`FL7j5pqOEorH}Sm=9PpFbf~O=^@|ur}xti9U
;ef`hkaepJRwK9sw#i1;E$a>T<Z$6DM?sUItx-0!$G5dU|r{MsR|kLDQ(OtUx1cG}6hbPQ-gwq`F2<3%o}sS2WtnTpk%N#phA;ej|Y5b?<tQN>XXLYHT
iUd!o|X4PG~cB;;ym06HCY`+KC9sK1AOYH9z;J)h73rUEkZvIf}DthF4G24yy(OilID@eAwa5t8VZ91SLg|D2wTLHEXI)7(66tp^co_6F<({z)i-5=q|
N-6*KfahbG?>#S!Z!=k$XLPF-Y3J!ujABOv@8(zUC6x1~z@cKD_A0kN^oUsy4(&K3n{@O?gVwI_63(`+p54p!{hFhzFv@GmPQ(PjGh+@?DOqoEO+(6{W
?Lf>qoUA*U7M|uvZ3eg`K4eH{!PdLfgLRz>9PBdPvQ6WEzh;d{G?e_xpBS~F&TI6o?Wm;^>PH2(e_mz+MzMkDi}pYaDt1HK?iucQTrrFxC!J;cv<z_!A
y^3oyU^DuGh^=2$Ovqd^u_jyP(4$aKHZ`)w5P^^F>5F*wzcL`8R1Kx2B^Bdj>o;)%1Bmv_k-^<7h~M2S_3las)*l1E{Q!o1^xos(!*oSS47ON(gfU6N}
(Plo^=TWUi@EB!xCn2GKFbQPLf&e#}e0i=^|&4D!%T`!qc4-3+~=*`#0u)$s<Ug%XD}q)l=iZa}21<2*|@gZVbm=A<R=bYVZ(?^<iW&==of7{#r6lnJg
?>G|p1!p;@08FL7O`9xFzz*Pp7Kfl7IF)ygn%mGvvNVh=95hS{ghF$|W<I_-AQ!?WjV1d|48>p6HOJbHd7=NhwOl`JEd4`w1}+`inyz)8_)I>_VJj901
y=Q_S)2Cpzf4~$>|DBc3k18OH}+CE>Y9%gvHPRHa$z{3%SO#sSG!-6<R=eVeN_^9!-IWVE=rd_<DR%=u;n9~$LP>dm@AXIl^2|qUG6nv$*LTAWUG&Cfq
sRmz*=NG`^br^%XO(Te8*>ezYDxs;F@5TSvgcTT7S&5glqevCR6U3Ttb*m)KR>+;O^M#aLuH-e8-vWMn_gc+S{euH1z+4sFUwCID8r{)o4ES6oa!ENvl
VS{sE${R<9W;y$^AKxtaCCv|yEh$Z7Gq6*7al(qab`YcIoBfiqNI9hhY1BrGwSP2K$!dBoLY(Hz+O?2VbcVa{bQZ7F;b<GK38Gbv1?T;inl@XtL!<5yv
74X5I*ay=yDc})$A#1<{Apg{HGLHRE_7^`!Bi}#bii>E`J|h*vz`miJJq(_#o80WOArX&>u&E|5mubFCrUCFP;NNG-q_5sRV)Sr<8Oee&JFDKnlnobV-
Ep{=dkki|K%UfZj@kvP?q^2R^EPxGwjsM!clNc)Om$cYE8DN2MbW{Ot_)N@kmNJP%{6_35ZdnFw`t18l<Q+@1N0^&U3(l`aX0pW&wScp9L}Xdux4#+H6
s$V`YmkGO@tkqxDa7Yjlm>?`<AmeABtqI@4Q`P_lOJ{<<r36~(TIC}fb=}iG86idoYBZ>}jNl&-`ORW52q?AqG|Lr5M85hha$>3oe;Q33eSvb_PsADO<
LXlLRSrMVv&ACs(!Bh5nZ(ygL|9wT^rN((X$$ZX%e-*O@s71FLcVX^EHr7}ZL`Ugo`G507OTv|vxVBoY(2Tpp9+Bg?TExd!+Zeb!yGYXay60r-<K+2*y
g{qFOHA<5B`o__$(c}{bOm2PgFlZ&^XIVlkM%c3zRoh*(bs=d%fpi`{1$ez_z<WaSa;n0(n`=)%*W<TCi<>>fAKWbeoJ<ny6?I}ilex{U`nO*NY*xrzc
7HA3MhvWMUywBA?0t=vYa83r<Iefq`FCmG06O7-VDYCI|MEU;k7B-lHy*9gYAu@gJZ+me^(eU5i_jws55qIiI~?nIpBxZsYIT=cr$*ZLA(tkg%f{%JlY
~dc*xMOg3!in9ilg`+8@EU;~zne$!NZ53t`{2sJ*1)kd#%?hecNSO&qwz@LDU1hG7pb@ZQ0i7PNu+-ssT?`G9{^0#^V58#8=-!j{jh7wpTJ*$FAJ;I(m
1ZH<W~&x+v6IM_*pg@5o?X?8SVU_2{1imN0*>@4#hNou27f4%ykbj6#0-4l9Jv!o$6-19Aia_OcE)r8V{ytf^D7=fN5=hL$Qj8u5{Lp&TMxIT0{ZLXhD
RuN87000002<P`q-OxNB00E(U#()O^)%!(avBYQl0ssI200dcD
"""


if __name__ == '__main__':
    unittest.main()
