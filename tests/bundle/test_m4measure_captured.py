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
    'proxy-calls.jsonl': (31212, '914ce9811ce554b7bda6160c59984357102b4147dc5dd87e3c15600c3a49d5ee'),
    'proxy-c2h.bin': (1618, '15df102c7f7679abd3f33cd250ff9361c2cc54291ffc0d7746d3c367387edbad'),
    'proxy-h2c.bin': (17409, 'b0cb784ad57b8f74950048d082f3acaeef8c42613f458574b975e44e03de6446'),
    'proxy.jsonl': (10982, '14bab5c512ca1a55982c16c21bb84aa4b0e9ab0cde3db1af0718478b85aa47cd'),
    'driver-calls.jsonl': (28094, '5520da8d1c08fd71a10ac0d1305460f564efca4fae36c9e1f0b3aa3d59e1fce0'),
    'driver-pty.bin': (4214, 'dc795590855410945b3ff70d6b78fb56f3b221e3655e3c8e13de9fb8fde01173'),
    'driver-plan.json': (82, 'ab73f6f703b3d6b40ca76ae630700f9dc21314aa149070701c776a322f66dc9c'),
    'driver.jsonl': (3528, 'cac4fb83c83e9ee0878f6f888629e9cd8b118d89e35d312f352f6222a4722de9'),
    'replay.json': (28804, '560f74deab903c5bdfe6f7cbb1e6d8201f38641a893ce22c39ffce8cb2239c96'),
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
        self.assertEqual([s['latency_ns'] for s in got['samples']], [3474345, 3966741])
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
{Wp48S^xk9=GL@E0stWa8~^|S5YJf5;p_H7AYA}Gh=}4hD4i3;CAl8WAYz^`D;?E#1u0SBH9Ap`e=ZmFGoc0fZJ=%|ZsiEg01r!g^s7N~67H5)6CeKv&
1860h0AKXV22cAzJ}v3|L*Fa2j<q<=FlI!3hH8Asj}P`Z+0x3T25Nq48&?t&Xs1h2Px(&h}&w39VXy6Yc*d6%<fY5vv&{8&7`psXZ60Gc0otsAf5JkvP
xL6wMl~C8FC2k8rA%m^Q$DL$$p%YLt*qv_kULQ$_y3HxgQ7k!Fdp-U6(0kXc4B%D)7Krt%)v_&5_UE7F?J#amNIZ%(U<(oM)t8Eh%swTTu19aL(Jt#rH
HLddz2v6#tb(gS*h=X+2WPF*8j34qYpivXle|s@dA3_hy5r{CH0a#D8opO4E4mWEOOM63~T{eb3`my$yd;L&362Ts>R0mUy5txgO&-&$L=2C8Bx~bz;a
AWz6DDwv@eWEH5S49<P_wJ!}zz2ouG}l#gz3Z*}7tVms}q5SO|dQ|dq)$g6<&f><svEB4dZ@gpu$M+!V@o72<+1->4D0g|C;4~Bs0I6O~ziZUfS%xA7S
fL3AhWFU-PSEdt^U4wAr56WwVm$hQ=JT#)k)+8vyF8*R&h}b)FT_g?xxRIe1Sf%zp=Afexvn$6jG)0!?r#h1g!>Jb0bUtjG(=6~>ZhnmMqyn_cH(b&P%
C9m<JKDrVxH$H>Xsvk=csg~;F6ysytHLN#R*}o_!oc1+qU`}jzQ^AK4fz=ocZmMBAy$erz$q1DQP_LFq&^SfHNXs(oQU%y71O*?U@M&<>T7gRlHy*Ux^
m<l{ZcwedzJb-8enW928|k&QJ;^ef2813w0Z*Bg&w~{-xz}E-NgV}pco|t#bcOn4Cv3oyiUlWClmA?q)RkZFJ9yHvm|o(6TD&a$Kb#8?s}+Pz@Uk&5Mq
*IBG`6|hlsM$Pyr&i_AABRBvC~NdGW+KSKsgj#HLCDjR)feBYO-{By3igxixdEs#|p^0^G;b=4$e5LON-z4e_)yX>(RICabO1_~ZNOTFW6YJQ@TIBQ+$
px62B&r^@u>-sg?-9E0R%sp2%$9zLsy@c41}U)Es3*LV22LGS9Sv4f>S7EFc95)lr~u)T=6TO;JqK5C_xh5Xs0i5x#*+#W+WbDP@|tOOQz^Eu1_I8^|%
v{YahR{y9QMp0h!JDLXU9^(eG15?;owoUC1t$72ZC5LVTJy~<kW1JTfB^MV>Z%5~D-b{x7D+2>Tn8f`WcNOc7b+xiDC?m+I7*5BQ=%hafKyk{G;67(s)
f|r~0Ue9rnZaIUHHB{jEQ?-H)N@DCZ{3#M6VI8)jiz@+c|cXH#~HgPnRn9rzJ_cMsy|eeHOP2HMrohs7Guvs7Yi`i$y5bmEs5k8`=dQ*krIBRE^+hXi+
+SsU^@hK{AqH9{hW=tM>9_VE$9Q37)TAd7LdQgyyZ15>DG=!XXIva_=2=~+}XSH*8u(ouMtav(2~7W6wqt9cT_PXyyGH8n`EKdZaJK?1srs4oL}v3Wx+
C9X2<YHp5W$rNXZR{Sv461Fw=)-6rvcir%tRpuXh(f*Lv<ES7wRO>2RMFTv0=Lzwu1{M$aSrBhe1opiCBeHOVW0&2Yo7)dPgPP^@NT$F7gM1(|Z?#CJU
1uU4eX_&cQ?eJ-t$;pA`J)cID4rHA5e)HLM3j48@KgKY^C?q(={BUToLr<qaCbYdUEno<E$kx#DIkHPG&cjhYR@ej{5Up0w?eNc=<U1uhWe<Me-s(}av
lDnx)pNN|G;qEOK!BCsRW5G$yV_R%u65Q7q|HD~`kZ8m)ceHRq4i?sTJqE2ak#as=btMdG+~tpU$3k8h>PwL*IFj(DHEeV)5d=K-@|?4i+dVf-MYP=>y
$zD}shoi?4%}|jK5t8aH>=4~qwgZ}N7B9-ZN<UplqQkvQM1oCQsIMS$?)))w|SRjnZW@FBtQ}25vhlrR?iNR(h?tclYsz~pd;Dy9kWcG6f!D5Lox8z5N
j4Iw7HB=?eIda<mWF2I!4r*luMz*vvO#^$q&XoDpc4W+1Vz5-m2Pg9VZ8*pz%_H9kb2QIaCbBa-Pv;&MKBMi|F#U3a+BPsvSNDp}63J?K)JLgm(~cPu~
U?A5i+-bKacw5Eu^((`FfcAnYj(gFYSZ`IT^^uZxZMT>z;&kcr<!qYi~&oexDL7p2TyU9{pOXF?!*9Bv0gwoh$=6?5Z4(}I2aU~z7-m)NyLnlV35@j`w
WU=a>w3ioW5dmhyYWl%upvgvFcc7Uzx!f;A`#1GHxWT_T0>JiBgY({mFWGl()^8RQS=^45n1<UU!uBE&F`HjT<H6fe(RYdsli$upQ{Eo#5H-<R-p6$Sb
Qo!6pind44T0rYFes+qV<C=Qi8Hwk_@QxJW$)VyeuCH)5(*Hh(Q*X%LCjQ(;oRig0cca^G8ZX}W<>Qj%iCyB0_8pHyW#ESCC85O8h6OX|KV^N;d&hg8Y
Vj7(;4gN{+4ihKdyXX^RwSpfKOeoeM{L#V4ek9-5~aNv`p%ov=*wU5567eM$C-}WV!zed`T>yv{YfUqBe5%&NA>gIdiKXX3FohFNhu`(nHf)?#0@tBo(
AVGkY$0b`Ec@)POQ8r2^V6OAK)UddRaZ<eXCB1_`KT6SJ@pZsJ15X)N{NHL+9Xyk!050%i6yO5}TO$QbO%~hmT0*gBC&l$hgpbgg4<qdUzzA=YGl5KUw
xMbY08-Z%2+vu%_G3S@1Q`f<B7MxlSYB{6k(+Hp^4yeC;k$zhdTvNcJcN!Tq43*M~FakiZmbn=Z#x*e?D_&ZT#Wo^am6dI-<lGMzk&-!Xnl-8BNWhugd
JVd%w!sd~|Z1(o{OWn0<^#5D!kTT2b+>0p|fd0U?<>nLZsPlZ(XgZm(GOG?@g2Y3Z0+`tOp?w^K2jKJVLkOa)2JojbK?o3H&&X?4orz0drsoe+X5Lusq
7eHEdM^FWKYC9BAV)Vd}w>xASh<fOHI*F#*1j4Tbd<5sNB$$scaI@?pbvY*nwo@BZy~R$^1}m!c3;!&__<3&DG_Ha2x4Tj)PW<9uZ$1W2H3Qw8)}sv`X
9N~iRl<)k*<r<hm{tT5%7iwn*C<v-)y1+^&|o<`2|^43$t5*u@w+;~%!@Gg#d_uwZ?{KE&92J^&VK<%-(rCcMC#td>PBC}n+j~f=*o9vzd}-bvrp+l2@
mF168kJ{V#)Rx!R<%YL-~q$uw-vv$XCY~VX)UUTbSDJyY}<=z|&s#7+#89YvTth>4c?vrTsQ#Sc3*}-iG>D=Hu^P<#H>KiI(&Dkbq|i#S{a_wp!+dyB>
v6N0|h2-}9{33#Cxs&xECp*@82;!F%}3#X9?&t}3g=ADiC{f;nNxr-mwM)DcM|J_{MRGKwi!m?fh3LV|SHEs;chc_^rLY-ZvlmHl>@%#R>Y{J*4dIp7~
zk;sSGn6n?1aX?JXq*?~e$Fj>Rc+!FYwR=F`o6J#a#~U4>iuE<I!#C#+H!!;@E~LuSp6Ta(Ew<Z$MDyc;KRcXChl<3Rt0JU(qs@`31GFuWlWhuZgXL}l
iYty6YZ?{~Ly_XFk0#PLFhmPzqREzSp=;i5C5pRf4R_D~azA2dD%P7#4B~c~$(Z)RmtAz<)nBH5J0Yq0cj4Vk3aRH?``?&!t)~Rg1l_%(@NP3y_%Qm(S
>EZ;E42JH+-D#nfc8Qgxb(Gtyue$pKVArwj$hw9;1lxn>uP>`N+d~6b;lIxTL|mNE_^n%`?Wo-2;=r0yp_dMm?{zUtyn?PKRoZ<`9Rv7NPLDL_i&5Xbs
x4=JGcW{6lloJiXhIm;}U^Kto>HJ6a3TlkVS$Z{R)7@W;`YXsT^q%fFo3(xTEv0EnzO9WXO9;1D>~(ZHr14)S|H#KR8tniOse?!5N~UZO2|ah&$&xOec
L2kg_p#4ulo?mv8jaRLiUsU?ENXzvM@wk6MZ@M>^PCQF%4UE&zPPfF`|gVB`L1g_4AG(p36Qm32<YHfTiOz)vTJ5E$nHQe^OxOY|Q$xAJvO*%4}>Ho;Q
@Cot1UTfXkm(tq6I|6q!GU<D4iy8L2%_UaT3ZR=vquQ}dk(K@%OjV^`Z8FfM7*hlTu<l`H!h*Ke({@p!S`1aHy+x{%l6t~8~gFBLH>i+xVB~j;9H(+e+
K<S83XK$0e!=dPj8*Rc|3j`Lu4eO!IyB?Km)REP7FlQ;$^IX5DFe=3m6tOk|PNFPom`0cr(T)h)iT19d8Gr}oc4!tE70B*ad#wbW%VMWahght`+ZmYO2
{a2_%86=nm&4Ml_+I5+Y&|o)_5{!}umOZzvjM&H#qqf_Gl_}d%|>_>O#f_Mnr2seK&VIcYDS^lVd^k0K>jiQ0NMUmehytP-U>dOHe+^$jB<x*mvG_FtS
kK{Yy16D5no<oRjAr&vRV#wzrfgE5sBkufO}gZ(WxV65mh8LK%Mt;D=~sF4L7!0)}xn=l?(+FQo|{mLfvAH`RDG`!CU>OwnV~-qH-KY<LzA7ZX-Tak`p
6A(p{D=Mmb!!OD^@yB8`yp>4?yYKGf#vY4qLi+I=;-V5@T<=eSUDTygo2j|u0{5ogig{r%xbkaG%je#nkKf+sUcbBBWpQ0931qYAs;QpZ7tM6^Vo6YP|
h{^^2wpvmRM1#GU9m<XDbE_T%w8h=Uab>V~TIrC!eilQ!?8Sx<2vWtu#{2rA>JU4O{;Peb+;$N7zz}{mej^~70EBs{FDe(7!o834kXw9XOyUaZWP>2W}
rVp-05o<vwdEr}3-81eGn7k~t;q>EudLItA*gRgFHCTwbbTy$l$@OLmaQlI&lXM6G32`}5%4FirFoz;f+8{W7CQs;~EOaBT)noBvSlY4b4tKmi<9uOH_
r_pM;t6SdvT%@kFGlhVI&i;n>&{%G=oy_DFfA{*w0QZ4;R5KwMqQyfzv;r0Hf{=%TE@0qRnXC~p401j)wYf3^%wHfVaqhk&(q}t7VJXxh8v1qHHfHA-S
4LYZJE-l7e2Q?rJuc*ZS~?juS|clnO*|h>>p3^LBGBG)A0m}6k{unN_C24Cx&0sp+3c6XjzX#-!9X6Z_5{5$T3bKVMyIyZctVSj~A7ZouNW_=n)W#O_m
#$!a!FTH~fa`$U?-g+lWJI;~N=kuGy^O%K-#{oRb_ha5W&9NT{)Ya~59_9Ikb>tUm{U34($>d8=+>F~+@2u#^~9bf>@<Gz?W%#1+DOL(f#Ej4x8v;9TG
SR=VPqUToaW88(eNa*1;E8ddJJtPO)dfqORQ+mua`Esy+POwYhxq5g*(tNHl{3D9(&1i(wZbr2`JsycBkla%?3>*E%$bx7nu=$dKYd^8Lv8T3m(h|c6^
*A9Wm>0o^G1FTQ7A6py#^?St&u8MIVQ#l(&Z`Bx|!a?wqP4Yj<vf!AYIgaBS(SuWuFq}M^`QHSCzOw3;#sgrui7Tu%d%KTu3rmAPqlEjJ(&b-C8CEo61
mY6Q@9&|YN!&^PhBa6CN-#7B8D~RbOo~m4HGumhXF~Xu3Gq1APD0$6LmoLCFl3l!IfJM!KdLA$(v6s9i#Sv$Pfm-O+c1a%z0uB*7=SOUaH#0);=20`iv
jCIMpY^*C}>_$*3pq^*>l>wRlhosw{|q33$VWxK6<lmBQy|q=-Syxfv~7bf8AlSs(v=$w2j3PY@D9kjQXt4CG0!COTv2W3&W<c{L8*HT-rD#9^H%;aLj
{(InIvA*h=&vyvwLBxe`$<*GAcy##z=PU_|}j%%y!aLYPuyr~{sZ>;ft0+0Y?XKhdIecNv&4n4B&$@uzAhHdP<D+Na)EtExIfVdLbQSk4`9o*HR&ql}n
o!BV?UlUFhI|HWMtrlxz012k(&heaqQBhI;Jsqoe7Z|DI*8v|{uv<SO|bVxo%9!JuJNJGNJSOE>IDZ79$`RaYs<WsTCt7$q|lHx)=<<Fn1hs2w%Vk#bn
6v*Jyo#sV1)!W)Ec19Wo*c;x>sL(VZ9JVTf_^_IG65axtOoG?ONA|=?O-+b-6`08;bi6(U>AU?S%-V?1&p|si4wwbuR4KG|YFlNa`=*@RGZgLWF^Vliw
>#JIac?b3*(t6n3QD5UKh3gKj{XRQ$1VE|K^+S~G#Id+wbX`T20XiU=Ie(kqWCXgq_oQ~GO`Vfbn=1rHq#|C97%TaV3keFu7-qogmyubZmLCy*Tv!sTv
$>UM%3(DjSMB?>-fVedSVVgI(jbcMTj>PbJI(yNN>oJ+ML$J@>;3Q!EF8?ui~X>qFKcXoe&wDxD`b#2u<U<nW8WO^lIWC9jgfs4g#_-fw~d)^PYt-OCN
RAa5I9!*V@Vm02|m#K%yhz5zHs{6GfwucLLJC5vLN#DAi=FfJQDY#5ZVegXb?e6}p>65C`DbwaQ<-5>uZB5emHCPHBRp$6CK57|pvvfPZPC{%4G_Y)kf
TRmJ*``9bp*xOr+vT!zxJ;?|R<NnyH4<Z`t2BrOV6sHGNj%HAPa!Kd^Q?|Ib@YNR3QI~>D`&)S}nM|c2-`hAr1igPnnki%cMZ+i_&T~8r-p@_h(0{iKs
I1XIkKMO^&?cMc=6!Sb6$}}9t9WO)o*jZBob14F+$_XycR1pIhb)AwVXo9)r(P6bnpp!Dwr%6F3$#F59=?kbvP1hNvIQt);uGo%<H!8+oS=n56LgvE6i
h5doD&ud~UaCal=eaaTb;d<tf|z!1l;=l@U9|vQ8<!m_wT#yj%7aDo;AhTq>*CA12DD$vJ<voZ=uM7#B$-+~jE5y?GtU)obV<N>EUBMyJqA>3-lv5lu)
kZ#+#gVKg(~>ylW0M*@6Ds#GNjQm8ZG8()rcF4i&4wsoB<7Hic1B2Dj;v%#79(VkQS?`-ljW9h@-Xpu<aj9;Xf-nFCLY3!cj%4s&*11DO7d=2^o@?Ve4
KE#MN0nMQ>_gOkM<kb=8#v6b1*Svxn<=8JYS0&2cjEvPVkL2KxQ|TLmmKHvkqC7yj)*@GuZNqtvHUgN!`TFUB0KqkyM2O<e|P>+pJ6ikpLwiey2%n%*`
RU|^v2Ql%GvndaOyY__=u;}}wlp)QE}zHJSS1`o$FN0?yXI}9rYw`be8@kMrIbV6Em+LUb=sqX<X1o@UMmL(fmhdu#wJPLNwJ#T{ue=I&T5Tb*W9Xjiu
vw8hjnzVeM8Cj8@CM*7&kLuc8Q`TlZvAp5Kf#5&oMTb1g0Z-h3yyc#MBCWy$0fT0$VvPVyuA>de+=dP^X4;c5bx7NAIvg`1hGfoZWv^~cm=fQ+@O?jMM
VSd>t-jgPY~sA^pxFXO4EnearDClatLr{S@aeR}=V0x06lBJF3Z8R3hbd{#`B^Tc2L`rJ&xvfuqp;8ED3qg7$84k2a23E<SCOF6n*88JqesHp0DQ{Fzk
kV5Hkz$YDj;s)bMG8Krd{l0ad2jIDT>5hUA7gQAWy{JKxe`qG4+31cmY~GUI(fr7QC%Z>SR!t2d`oW)#Y@=P5HEyJQ74ZwNusz#u~wc9*2IuD3up3p(~
~jM5dMd`XS%7c&5r}zh9wYzz<0E?JOq!7&^o(gc_bc?bGY?dyp4m&WmI_AHplW!YJd_-!4yZd07my0u$%ImFHI+Z`yMz7=)=@Ece>X6h4Vie)f@n85si
A%Ng~nkve#7a1ZHQ9n3i`8Wx;PU0dSCL;1_T{M|Z3El|Y0Svxx=Hab=$eJaxmy{N7fA;<JDo#`8w9il2z%%ksw`)~&P%oBme$8$hO=~~Gvb31F*`7)E9
1(}H}f&^p;XENSy^_=x{1+KDE$gKorPdQRD+hHD61D_z#m*9NIOHv(1R#IJFYW3Ge4_ffJ1!e_BgSm@iLFdMCpIHmGz=|dDMsZN?Kp+Gk$PYD6L~)J?J
8fuU{mznxG#M4OuQ<(c0=fO*z^P7WmYc{QR?*}RXC$7#+Lr^;>K^$PxnN1+NkWFIQsrk)T3+pWm1qy8u0>rsR<a%?iCFOs>z{40m@JHP*>{ho9updB^m
4f=(>C-C4Dr@;D(PT>K`j}n3g@eXdVTM7lT7R(6o_F$K@oj`#NJy{ZFM#)07pGwJT1MDV)_NTPus8+kg9W{ga!(F35NEasrrs0Lbg|&a}f5t5uXUfRFJ
20*im@#<tKnb>ILC~;%POL$M%dG9e#@L*O=$K<O1L2-v);zE@i6JwNp`$-PYTh5uHbJ>ySlrXzWL>F3!?*h*>P5gml7_@uD^*O4TEf836eusA)pY$Ubl
9T`vE8G6OgvNI=$5$0?-cn1yw?<HozvKmlOEYLBvh+Z9pMPgDyp;f`E!xtfZ=)U<N*V37Ct(Sidd`9I8tlSCe_4i>hG-r>JjxmOHjr1yp+Rv9-ni6+b0
btu*%ub9_j`zeJ=C!zEIWy81mj;&7}&XR3q=!x$u=!QC`op#4QTHKHUChX`)owrrYdYh+kQ(KMaWqnzwgMg)B0(x{SI)K`7r9Maq%w}AdqRsLPp;fPIM
FqHsI#9wMM2|@Xm#(c8wP2en9za;eb@mJGXqW5{yE<IRP;K`)Wx{#=5rU%?Sv=yOAr1m(;^0k1&0Oi$ZMuqEcu|2M-X6lW$OTnP*S4{sM+{BRKu@F{j0
AgKav<UkEW*1rmxwUIP%;lR-6*He*|XWNSp{2R&}k%XKmri$0z@*7&bIXOCi@c<UQW|Zxm}*juuOK?<^(|jCo;*pi!+e22<<w4C~G)s*2nb1cxI%VidD
52GS`*nFKAQ@<Rzppv17jVU91@vmHAw=rtq1n)PO?!zT+XL=k_<d_dbH;eC0c$9p&G%O&qy{cSgq0K}5K|r7iApE_(`n9ZMV09R6s+N2%(U!A9V8qo`=
xqJ|PFWSZamtIr0F61?1tM&p|N5|>xJeFt@L(D9h~vmzcIZmzRwc%VW8IgNXA+GZ{^+69EKm$Mp#Px>^icq9l&E;9Vw3c2NNS{?Pq6f{I*v5Ub?;gDi6
Gu7I{{5hB}={IGrh0EPc#A$F~F@buccG1M2t*Mw5ll5w|v>}w)uhUBc{K*A|#jf+LRYLj7;4;3Y2>uU%sF$IqEPbN)u>J42#3Lxdt_==#Cgo~;`^jDNP
UD612J&jR1R;Ifz6Mcc{BsFO1E{zs`9L_efeXa2cH#F+S$i@GEG?NZV6&?kbzkA$QuOFa)RzkO!D>fJ!Y_|)9oW<!Fm!W*lRgr%rDljuoyHBzVc(Si$k
Z9UIr|{E#?;<{2g*)0oC7SFQ|%)GZ??Q;*2%bN&$2hI<M|{vQxF`%WV1H`DCPr_yQAx0wQ(CXYK3J;>r$C7tkB~|#D)?|s5l#^(m$910(IP?i?Do1!4%
ux=(7oY8%ljz6YL7uXn_LY#UZR1Ph*kfR{hOu4%>STM94bfU<HhOmzz~9wXLJ7GXd)x&7q#l6cTb8l^f)kIqfPlEy6{(mRDLBhfVWCwtoYIH{@C24SZX
XFZQE|fd77<vfD95QT;q0#qDh+d4-xD)-fF8kz?w9cvsphy)M~v*XqY>mp01>Y7GxgY-M5PrU2|aJ8IC)LPaRau_&Z(PIRif2Ngp(#u@Xkq+e%xUIIaL
PnQoMNBoJE1le8q^_h80U~0njYgWz}=HpuJB4G=$0+bW61RcU4@^oEh++$q~U1t0$0hXwzZzV$aIk(LOoebU}Be3I}i9n3lm=tF!OqoxqOYQ<(8BGJ6T
(FwDs2%Q9ZCz)`IktluCqJH28z74c!^RMvj{vfD8so8X+vKk4h@V$%W2%3Oek5N0czOdVG`F5-eNuDvMZ8{Rf$nUL^1&~K9bNFKc_ZdXm!`aGbWAV_xC
LvvbF^_NV$9^Ea4itTd%Pro6{NTve15Ut*!xffAQltW;$cQI*GJB{JrlJlR}9}<)OUpRZ=3iUBGr*jU;L1T<`vR|-S4`8i?CK0T|0rDr4Z_pKIj?E1;*
7BiP5#OV!S1oVw#v-Gw6iov-=#nGMmAAKZT#bN1hF+*{p;rqezcx<v^8=C88Bo9x%}hN~!YDf;O~?uJ#kdzU4QNT<hm{Ha5V%b<@lm=?JM!!!_Yfif-p
$yAyU#5=0z~S85)^^Qp1Gg!shaq?r!Y(pkdEer=G$JOAiG7EhHjcrK?I(NTTVeRuFuVB#kj_B2c+^$G`}m%@*NgI77q14A2fQ`5C_TSG=(rvknYYoNC1
cc46gM~BbaFzwQcTI()5Hh55q4V$&|x~1}k$<7iu+UPt>2TawcKg|l@T?6p@vu6z*oz9tO(kq|6hmbYE^<-{rUm;6&ilDE13LwvBv^1#_8Q|qEQcVf4N
!g5xdMV(IbAyff1-<_m`^I=EZV+0<MTvTS-upBa6W;(b^^()R3?K%f4CU0@ddFw++Zc8<%pxV55Ci*-v(ctph115cC~Ny>ui_;Off`;`5AKi*(-$JEC{
pF%>`%#zsM2a;f$K&hE2XE%LsBD=c+=>k4Rs-FcI{aP(l?ZI!{c?Gae%Lwsr3*e9mhfh{)=`@xSY0O#&&!B=tZ@41}4mcG+B9#g)9hikErdiU8hdv;(~
bj3#LN(ljx<`<a{E~2nej+8AzojzN38(Y(g47%!7vF!&a4zUAru>?*5Rr3Darpk<#f)P^+yS2?IIYLHjs6IR$!v1)7~5G<`UW(O}}f)8l@Lo_M2tuRyH
j@nKM$@tIgiB;!ugtx7tCH*w-ijKS*4`D2#NZ=0#**Q%{5b_@UxY9jQw+nSTAB%@T}Uk^mvF{bZQe+TAFG@0FI$9oR#!yBU&NMb8Nh&gFYAp$Q=;$tS;
8EF#5XYtDs(R1j%3!cG*44lsBXrE=!^fCy?d&r<C729tcuQ11cMA<U^be$JJBNVByz#(hC$%`ia<81zk5^Sq}aWC0SthUd7@XtREVcV@u>_{d-{{dPOL
^yxlJ4!!gKNsezgfWas-(@BvICa$a()iN}#WCkgg3@agGq@dp%;w3-K`%0;4D7aJK|xV8`NpHG%P3)lDItzP>x0xbE}JEs`3u>3Ie-#D!V<{F0`fbu!i
}&q`ADEpDvh`HvmuA4M244~b4j-z0Z@Q1;z_R!UCItFa&X6$TjRx?>%9xtr0#~n-dbsLVq~5-xa6GQ;_eI`TL*eoUTYDsafjW7{D#vh<#1YqYH7Stqaq
xR0v;7`=L8kU5j^W*c6uGHa1`pNfqL>L414WH6P0p2iB5D5JIkoDQ7~d%QEmBu%*-_4&u&TKVy*6j0dkqF@_8W&X(UuqWCV|=e$&<o=Je-k?3eb3oIOx
N)z={s%qS3L>|?nh?|d@2WX$5k=I!*40bd6LpQZWnu<)e|CxN&_e$T&RHH}TZ$aeVr@k%op)=R7D!ImIzbXB*l3;3VNFg>=`l(Qxsh;iwnEGp+?3Fe=x
!LT<?pg`~<y`(*V2s0TY+h`0Cfz}%9NsY?OkKU}Gk{ek{ZpCY>^zOQsz?QvZu-7Dg9IT1H54JpOAD~J`!a?lJ7sBGdp%V*T6$b{AE@?8)>+t2v0%nDnY
5s-5p3#3H1{&Vtw-M!y<jC&q7oK!u?4m^=cs(7S-XQwn#qOQTkj}BLgwB;x8d8L>m4QIUfLnG*Zw08TAn@h{m~&xvw0?}LW1CL)%%93eqvL2UD#m?lOd
VITCIph9pwK{tvX80feZR-{R^9rO{HU~}U7fi_<RRE0G>4CVZ-<6vZvDFhBAq0Ic$uMV?YT1Gj-h&#;sNAJdSs=UZKUNZA(?<-AF^;$^9$J0YefO2q(l
*zVZQYC;a3}(?GxaKbHtY((TB`lEn0dvP1YQ4LL}XR>%_SEgBiLM051~q-z+rFGSFHBRz}i&90ra7@zq^5p#Y=1Vga{wl`X!UFN?zk7JoHfuD`|jzfgk
N);WvoPo9l&<LJVp``(d8stAfR{4-@4^|GisBv8=*@3!`I^E;O9K3?ADHEf|LoKMt4>~@C1ihf(W%d<I>v4;9zpy!A+deO|hNpkcfMInMdzdD5t*oHsU
#J&9du|(^`lzS<i^+_Pt-lP4{Cuu9@PMLsYN?efQi$W^p9>G8?ke<~{w3zi_NDdl}Gk6^fANKH@@14lrdLPa<#?r4&I3AN4>M_I)98T$>dnAYA1L?!Nf
Z9q9eD%VnHxt(YUsq6o|J2HVb$Jc<ST<eXO*9*&|4bQ?dL1X-9q<hPDNgUz)%f##4JdMI7MSVgM^%@!!vKB>_D@%|H9{FNk}rj&<R2+gY}O=#n9=!&%&
anEu9H&m-j2-pnfNDOy&nA+miwuXUich1VXn^#Ztl26lUo@I7*;&ekt+&XC>UjeR91g3Q|rrU=<`L#BIpyPLaCX$Odde1XGoj%K)1C*K2K)`^1(&BtbL
K&Rf>d$XT3S{bFsL96WKK>QnqYFUeGKyC~W7(QMqoJjHTi{e%x(~oxyQLloa3~CvTCTj4C`DtUpNgMKa4bZPUbSQSf-cKD7?@SL)-7UAlK0Ozrz%2AZP
?t?T96*pguBnGg^NkMS8VBQuKnAUwT9i|;=(nW!Q3B@NU~z%|C&{ep|DV9V-vH||&@V;&_l@v<%-;ri~JTD#<E*n<d=iJ9bUHB71a4CD6rOm1>Pkksq1
oMr<FO5qN4;DO^VD8m|VoS$>jw@!+EicDn<h??h}_hbgNLHd&R=zuUU%-=8#Av30oYZsknpYN7Py_x(j%xIvZE2TWu=iwaHrw9Tu%DmRi<I1ZrP+<KbI
tfR2mz<?RBuBN-!8rgvpdx44@wvVaUya0H5rG~6%~$I#yZ;DpH;&eywrG;$h`5Hxx4bDxHtehXLEcW4*h^b%SuBvR9ZA_>Jlf2eSCEOQn{kC%J>kY}b&
Wfu!^5!hk1W)k`=AF7n=b@7T{}B*3^_E@ay*asuM(yIkHm!Cj_Nu_j3zY#fQugRLoYUWR?46z(e;L#6qjzCI%@FiEq_3hp9Ya>B%E$!rPP)~@QWL~^K3
tA2c*2-@l29H2lw;=h12b7E{AuX<?V8i?G;XoauH*-W(jQEG&7X;5&E9d!UGeyuvB^KRZ4xDe8m8$UvOj>kN0UF00dmd0I#DW;1!|GY-Cj}Q(Aq2kTbN
1(2XVl3DfF1sEua-{U5>m8m?&$C#s*Zrtu#;MS)*`AeYXv$P>m&G{-agp#W6K#MF!Ha{Ck7_1Rcwj}j~%(LxVv>&U~Joz|8^Emqv+YxZn^9V6SkU(#~_
!ZElu|6Q|D-U3Qa*7@d%Gm;i2JP}u&9iDEn_^~5LIdDRcrN=2CD!SW%^K1%9jX)wSsmD^klX+S`KjNU%?1avy8XDs``<u9aYcu(E-gQt;Z)Ie6DWFn^R
5)1iQ0vM|-%_$8@bVF&kyBk(FEMkZG2owg6A}*+!F=KB?58UX(xdW&PmtbK)8!s#^E*~>(dyoEfmBpCc#;3`ydS$PU|vMuIiQV6gMh(OHc*lWQB6crUW
j2q8>B~4m0wFf8o7=-nD7I8H4nj)i|CX+GbpRS9`e;ANzyyE#|-4OT_F#B>b-Ls9A-Ijn$Z|RTi$#DfN_X0POyLx-mv-CF!!EYhfnsZKA;n^_}<dUqoa
6HCDc{Ab%`*T^>#AhEca*@fdXeIncdJJ<@K+R;!7KHkBzH^6Mg}!0oyPfXZFzUArIz}N13Yla-ex`F$jA4ABs^tt>@u<^c5%`Ua#SDBpeuUkqJ%40^8j
Sy9DFVcSyaan7G15sPz(O+7U-&D*3DaDrv90N!v7$Z=+$t1Zw#aDuc8PvO!2aeEbz5ino>BZ38-VNzV9ddzPpJUa`>TblaFnTH{F)Rua_&L4`?(&7r`v
TR#3l?#->J!4^-9Rr+uF5dDlG^~}D?QkEwMw)t9_i=GN=gs<?@j*u$X-0=>#xad`>^1=@RQiXAEs;)1kN_cI0gZ52H*M_0iNfP-~(^XTF$QxAGd69%#;
CiL&VPXMvyZM_(1Mmld(0y~q!K{XoaHyeq6RXsE&-U$EVksy<TF*<9N|})A)}bQV=3goPVTT$)I#w7S|3WM#y@ykbsMpggS7`gbqEyC|v^^YU^h1Pb^-
Oog+el-PS$%&f)0idOSGbmtmP&1+h)!Wp>AX+`D1>zt0kqJ9nMKxw^ML!wZu$C;;!_)72r@YdDmK?mERjF-5+1M4>CZCFl3<H}6Y(=#%?1(x(PSdXNOc
;7M<}=AzpkNA|Cf?IcOL1Nh3PONrBbdmI65d`GUqghC|*Nd`i!@tzR|@~hpD|$V){gW&GTAXelBsa)l3s=D;ygExz-_mb*|nWnJ-t?B5I$ez5hR+C7jC
fg;HOh`*337i)BeI-RHiB*ZWw!QVYGYu7RCHUO<pC?Io4<WY%<HpUwq{WC){zbjhY-F_`T0PW?8LW7!Ize95CDeh`t}3Ykg427`(;l*{m=x{cEV<!`*>
0vso5rhaihb~KjYBzL^lYHpO!>+ywgWXHZ?eNkOYEQZM4z)G#Re{H4hQj=t>3_XRGPvRNYM5^DVr5VXfXHeI>?tD6NLc+jH<YNdm?k{QF+#*H8ajP%|k
2dKm3U1cb(~x6KQ*HN>Ltz!5yOUJRLzy8uxMQVZ$u%Q60Yhy*cy!+fKG!@G&Q=9qifW4z-L+?AK$BE$=bm~8>k{*&S52?x8Z<p0GaP)Zo6jG63w&gY?R
Y1->1gz-3HkCyy^L->l)JR}J1d>22FZ0lEsCYPhEi7_7KL*BxnZ&{h~-@4j?rH}?QCbmB*S@0(T+pf!jwYzhEAKGr~YQQ@?xRwLx-cfJwKIvZe{&4|9?
g;Z~zSUrJx_6rmy7xP;8xUHRPs?H`zWJq?QVl>mTK55=c?l|H-zGoGj|+mX!D6Ad@)K9p(hHkok5_Nq&iBFWQ1MM6)KjeQ>B!`(X#c%O80S+#o+sn=ZT
~2<QzYpFsD~Gg(<utJ31u*ghqlSvX7Pij_tc>XuFLE4c;*XP`!h1yXlgb=2*UIpN?R6I)U3)iFg`Y3K^gmtGWAOEHVjybbg`#h0V<SKRX)*e=2w2#zYZ
ZOBkjutl#8oyCAUlEE@#f*%?RaXD~8$#{k*GH$cDnX#*bC5Uh0)5n~nCg^*)RREnxDgI(=LX99q6wl4S==MJc>Dmf*8?Z1z0CYHUHLK0(>Fe|pZU=>w^
JO;tyw6%San}Y-k!2*Xuc2rDNUPt+fNKAo8GJ`_B{PwT7L{t*`N$+DNHuAJlILcBy}|^&zk(M|zVLvGfP~60oYGcWt5b<DIdI-j<KWcvz8354$tbeFP*
cCl5OqM}OWDOHkS)ZlbGQB$_y^QVMLiKH%6BE-C5H`C?dFp!9m-|KlnbjLBA2Dxm*@_oA(u|At^#!Cx5N&$_7s*l{f)vLpoM8<)j2k@aN|LSqYgZ$wNO
E6@_LyIjUwc`wO9n^V(f>efyuy94P3zbd(*e}!Y;5DOICyj5A4r_amFRb$F|vd_h!oJF7b1&!Yrwa5xwo9P`b@2DM&%|7XZ@F`guL}=P)tREGIJha~=v
nL(kXk<GDhofZTnz=#t;&vz6t6chmwD!RKz#2>3?Qgw&K_4}Z~U&0dk(+TOa$ClQ8Mgdc+<3!fK8-#wIxe(f1elV2p_^Lwq;DXxaBq}N)fa>YOwtHSh^
e~?&hQ8qbMySqYP4?&}Zj$esQ#hJ=5uV?-qZ&)nzF+Bz)jnAU+UOro)O@H7|P=SijT%(tNv(7eexyhlbW}@I=|5a%&xUtw?2fIe&4(QHS%SU~`ZoMQz@
Nf`AzmKcX1N;?Il;|tw+`x`yM9BE=*0-7IAzcYIDoNS+c*LW8ZUXl@?p_f1)Yxth->ZMD(WXP{oT=P({Z9Y9Qwf#oG#s6(8dg4)op_-05%@?M6kmy3yG
tXbzq$f|POJvor`wpMcB4T`X{<&T$D@5hOIj)o;vI0D4W4a|es7-w^LPCP&=4AmsK<SZ_}Vicy1-ok=$i4NL`D8KHXs^4@juHe!htvUrG6KV(1T%<Ql}
6N<d^+ip$u67O9tj})<s_nqBlVM8(z6Ph^P8_^M~?JF3f2?IV*Fnge2@QwFO2ePEhFn&C_{t+K|75$h=eV9G{7i-oWe?J}BgLPiMC2efUH=5_dPxD0Fl
1lIi_r&*uT=T}gsCf^+{R$cgUQwcK2P0%HQSSMqm*L}n`G!`+yoi0hS4gFT0c{$-GqxFU8UMC|=JvVm^{fg9nq!hE@?9)jNFcq9c1WZxX}Zr5s|QbfH4
Vk#FY*!nC@EyK7y65fQx2j0~bXjCmunC}2otpgrZ6r)a-_v?;AKTySjxw^pL@_C=))aqtTStD9{1T&=G6h`8DqMkW$2Q3$HdLa78nz0nFcPjqDy+~1+=
s_ipDKb0*J6`|u8@z1C?Dq&O5-$8Z;S0}dUmE>32BoMoI%8Bd*?s7O9Y2#9t#rc=&(E$fw@`Oy^s=KY$WE}fkJUapAlDbN-2;D)jhOv>+V1mqg>1q_df
^~C$|2_3Ej2y0_pK&gZYDuviA9-AFI3@SX%89YK=wSNs=9l|bDyH~$n5adNhA=4y*~?U>64T=s(vtC0Z4MkD>FX#`zO+)Pen%>oKC9rBCF>C9P^Ehc%b
Z7OI-*_iBD~TEzd%{+hK!BxL^dajd0(XtY5xHl1SD;+p}XPM6gBS`lFGzMFjVLPqo_i;G`2>{#UJM7y2O(rPQ6adF{fS_sX9}-#zK=z0cR-ZsmENlGTS
m2OyGiuM!H|&n;Wu0fqt6c=y7Mi<bJQ^jN?G;i6J3WLkzI8f}oua8>Qk{A{sXmp$8i_rv6(zYC=?@LwaSP8_OYgokA}(|syBgj>&V$TQ%3RW5uaMx`HL
BE3#{aQH;@rG75*D9h;7>|(CL*YVn5Lj96UkS>567I*rNFZ;5G!ZFY`&<=dAtaRC$Vo^(So0yjbb^>(R!}_)Ho(BCFk@PpRuqD0(l*-g0tcOu#hb{<K4
I2bc6bJ5_<_mLi8t)xh#5G(Q3o%5y`}!vGp0RxBP6`!hLZYRd{s!jj3w$fzs~HWj<R6W6PZxwb;erQHtTbT!@pSfidhKQsv%exCk1qRpe24dT3Ox5~4~
lX8Qw@6%CJR+vf$`L4WYSYi@?y>oWt6ebJu8vFyXHIdv49+>Q8Hk=Y*CKvuMp`iKV%~JO9yC@?p)Dt$(lChKSsBPBtL=;k-(NHFk1AyObZTMUvFlk8Zn
XDBkBi8S$vy2+6=XA+v)zz847=DdN6!8ADInGY!;N%+kB-@y1t!5;0nYp08&(_bh9^1hrSDLuyD-SIo*v?LWZPB=7LHi8Wosb2B?Mchkf@YS0b_h7kA7
q74*TkFRQJ7rC#`_cR8H0wz;{h`P^OSW30~`UkE<A?_a&v>XgU)C6BW<8>OMff2@$`@Z*~R--N2KF8U;Y*}j{C6OJdv_$8w8yNRzz&h`SphfMRz_0SJE
-8+bK-x@e=(Gb$UR88)*o{~Sfr&b!yJ^bI|f^S%D4Y4_3gi80cLgSD?MsO$IcXIfT1NNMt-L9?FZttg;8e?QyUl;3<ni#2&J++U;yf59tEvwrE*%44E5
~4)>Sg+SrE2Yh<#U`Il<?X{=)JfK4k_J9Zy^1|z{ZO5qrm|bV6S2@`RPRUmnn>^RgS<}d@B#u08aD_ZOX(DyN394{eMfI49=n|k?N<@j4JU?+D-tfuIa
!l3w5<!dcr_o8@b-)Z7F0EG&JOd>z1Ie@;V2s|YIxPO?)#pA{yG(W+2yiBR75bfGQZS9n#QtkVQ7>P<?tn(-t(LY67<B#qbHa+O~b@0L)9SkOBWUGjz>
hK%K+cv6FTVwbr)|r@MlRC{ldsF@e}I8eING`)E(5#4Tft_&uN+yUVT~=SfCOuN9M;`SW1>vQAX%cT}M<nZ*X0M^Du_QsKw|<<ziw-bO$&>ZgZfUqL8a
3k*ruzG->iWzAp9hNE(QSn?iQlPZ17JlO`9m0SI~A_78No`u2E0A3#HUx5fT=wn)swGk?n(NvRh(zHp4iT0X4DTF}4Vox`@3fO69=Lm~gG+dfg?PC(tO
w|An!^xmybA|=7lG>b^uSk9%K_ZV7i5Qv@|6Bd=3okQ}HpNH@m0UA9lc#>AHhsMkAeFqEk&gjo?WdNybw$Fa+<VYEon7GWxH&EJcu(+A8!o&n~p7wv_&
WPqcV0Tppl)2pR1`w2!D+x3llNFuR)tSD`o;~F`d#TgCQ72@8Qv+f;rb8tQ*j7cBsd%ofoQa=La{dwpflbc$6$?EHi+kdjo^K>Ia}nqT&D`|P&W<nS9N
hvB9>K=p?BZZaUJMfBo&96HkHn&Vfhi4066sQ+(I`g9PK=Uh1}BkGi_$FNDH#DYKGjx~WxJBLV|o&=hGk#(TcyP*i_l<w=TQ5|GICs)f){Y3<g#Q{<9a
~Vdh384b)4a~!e%1vwuD`dadzBL8hK~Z6Fa^<8&7O88YSOVj6<!kB+w&S4d>XnSaU!TV6`wiAI-`Q-x*1N-f<fTFiNl>p;p=xH_#AX;KB5S0&r^3dX#i
#|G+H@)Bf6BMC0Y-winc^N{a{i?~^ZFc`?QToOJ)Q<<&$K*mwsIJI!6i0_O?)VSnDV6{Yb$+hrgsrd(QMi9Ymk$*QHQIplt96+1K-h39U7uJ)@y$~Bm;
^)<t7WAf|Ep}R_vrX}g-28n%jt3z&5RHly>{jRhm$=L8K!Ho}&eQt4AQ>k{<CH;{zJ4QL6NP%@8&_9qRXQH$6g+*|rC6x9Rz$k&d=7&!iqfM7zP*z@`v
z~D0$<DtAf)aI?PanW{e#JUlsA7thrW3WkRHONzHLfvA&ix7$CjnK(dC(wMYN_B+c=gW=9N^{SKTr06mF&SdD2T;oS0=WFA>hN9Am)d<Wht4deYN!-x6
6N62)*~2)BD8P6S24jM=l@8`ph0IZM-e;esbkI;qb2ES^1HW(i^~7AUA2h4bG1bqzl>(*x5RewB<R~%$v*iO<Se`5wbdbfE6fpH4HOvQT0DW>Gzs;gRN
z591X5**fAYZW{t#eZPuIYxe%imW*fd)Euc?&I{4q2t1g&2fO4O5#AFFXs^qF{o>-k<X?@Y#OiHL62dB)Ql|E`R?@yjr#a=HCr;w(&Lg}JSQPc6f$3$0
-#&+(a>-5iKcf=ptk0446aTr>BcoZx_pBOibvTG<7$C;JYKtxkjcinyRbcI|x3Np--nP8qewu=y-S2nF9)1O^)k>9b&9}0q8o*x9+yDZr5CGaCu(9J;6
`eInr-Zv&6S8VV1roE0$MhjHg=`>n>_wN1AqDt@MJ-xf-bla|=s7otkKalA9X}fbg&M7*fB`<|_KGhjvFcUW5sUr<<?HBp(*9{1FY$r_kaNp>0tcc^O#
-x74<s`vPorO9kGdO|9`8DKEo69kAn)d#4Ae}<Ep<NyW4cmM`Rb1Q*$7zviKvK3y=Gfrrj?2Q#dXKGWJCwc)1w2A7t_knYBu{^5_KG4^@LRkO&Kk(nl{
v(~05xXf3h0jg8618pQ=una_MUBYu!%A(-1{c-<rsh7LG3z^Lc??iowlP!O1XGbyip;PQfy0iB_t0sz%)M}crUL-cppq6(C61o5Z*L;ofob?9ub#x2M$
k5zyLEE+Qj^KD*@ZUG2hnX%YCJI4=cz9Jcg1M7q``YUOx!1wW93G$<up?1=Ix^^6oOL|4_}rw+d~zxmij5?7rS{P7<}AYJSF}O(Im~viwOvythz0$0ha
^bXx7-tH2HJ$oRC(nooZ`M)p;QOwX74hXB^rjan@m(*o0Kh=w86bH!ipZ8LW@2qU{$4)GYpzH|iew_&8#ZKdDjaZh#YzTd=-URT#a>Kp4ZD0;}g%D3)t
n={l-{8G~yhwM!H8GTgER@~Qn6>I5nXcH@m<8zV}h~#TyZjuzt%$<DI2YOdopX0Km%^BO-&x+s_@_YBRMCGrFr+_f_H!9TSc$O!CYCKBFoO(V~3>4XX3
qQ8W84xP$PNj_WW$Ar1RDG(=+1WS1WoIL|<8yY8gAjGLmm%M=Tt))lmmJ3soJsjd9aaXEyW)Yx*)<nS1l8mz^LZ~uG^)N%FXp9niDBFeD(Z&5&SLEj=j
E7sMWi-Ue)6}kzi(Uye(5m8p+VA32oP0G5II*Lr&;Ha|1~SbK93FS*aegdn6#32iq^x>(ig#((X{3caiS_ILa;L+&zA`T5oRtJMp4cRQ??+&FrmNvxrH
a`1G&AhcbN@{SLrbZi<k|m&0KLABaxsHr?SH|4~C~Em~QK7M|LfIk#v!`_lll(73|&+8D#M>y!IC^@VHrh^hNY!fQ8uN$TIo9i?AMtmJ0=cbdy=(xVZl
4QrL@XUNUx}zwWBc^|Gmnw1N>)V;)a%*pWU=7YNQ$Mha}Xm@s59r+pvbmFiio`KhB?AbARC2Qs%WCih2<<Qe7~H~6B{+Hj*Gg(~EqB5Bk!GY@#DgS*ol
$+t<@OMg?8>U2`ohQzWC$P3<no7w-(zR{e0-x3RtNa^Haq{-Q~7S2#tgW&l{zCV9XBm&Gj0<aJj=!05m3dc|B67basN6voJXLJsnH&bv?@-<>;_;Ehm!
^^sC&<Qs#5)YbgXSwA02I0)Rn3?D!5CKpP1rwN$MlVBouPa2`*Zab)FOen(rNS<Zo+-R6gvqwZ4o0_G^oTV>p#^0@D?*?(tymhtbeYWG_5bE5qWB<bU;
otlKiEryr^z?#u#`F32zWiI#hXzFxw!{RKJyvvZjwL@4hQd?%XjFv<=%#EZp-h5XE8}`L9Tg~5&nU^!Uci~T(_+J#Z<t$JfUfQjqAQ!j<sIB#sTZM)|m
(-I9E|XXUU7<rRV`r`(DV$9>6+a@F5-~cP>^gx|T6M1|FSsnB-9)a)Ad&mCSW?B~?HI9BKDSXh~>Ob3<kQs&K%Cxnan>e`FN<SKrFULpx_$#K=xl&r|-
_W~@hgO$5>N=_j%T2b{OZ0L7B6yG3cpj^k_MaK()nNc28F;Sy<nwO(d{(Oy+Stf4sCuczi+u%jDDjXH`@?z;{(P^_N-Wz901wmXON8(iXNMV$6sT2M1f
npv|WfI6nN!yduT<(8>-_J-e(-|>5qvWb+|uY81OY1TQ#L7tg!>DATEkQiKps~_Xe1CvhgZ;PH^lg_V~`V5AF<D+vT3i~2h-F5glg7v{8GLPl8=ocs^T
L;pWd?0hn<dbAqIZ4#xtbzINq8S0E=dpZ0J6SN09JhAKyk>sZnaH$Sruda=pRzJqWRfC7fLG!lb?PKN_|UcdwUimU<BO_oEETB8_<n>-&s8cf7_4uvYZ
#LRaVk$$x;W!sWD=Gf;~a08`2a?AsQ<SxhJVY}eG^v1J0GbR>OqOSaVS38Vb$EGeS3QU-gST@LEu>!MuU$h)vDVY99i7lHwI5aKfN;j3f)sh(@SBqb~U
)KdH{d14%R{gue4J-iH37I!N;A@9vwl{zCWuQS#ji+i6;tKI;*e5h3RW(v)1+}<U-2C?wVrWRS5qk93Bde0yHxG8F&<QT@u@UxGb)f0I5QB$tulFj5i9
Or6=Lps1O}RL2Ys+>m6|nt_@`~-}`3rUWgtn<3ZC>>wBf*y1v2|{RQpALXd7mmOM7u>a}G1E$wjuLV~Ll;bs5t#(yb!CT}$=q_;%|V92O{mK_B&_&R8e
3GJrhxJ&OWLe<!mq;sFDGAYfj*|+6A5Gwdl1*yn#$AuQ?mzsXg(1TK_xu~n~MAZ$oK@ibotmzcEC3+y94!S0^2+J@Stx1`9$_qB^wmwSd8@juFSi$Sb&
bP#73bytAQ?vn)%E^>&t#sE}umEI<pP<i&HbqkIZ<=wu$%C=do8Hv|^MY%8_+7)}>vVV_Vmvz)4=7)|*{6@Lv_9B)TO7O&O;*a;&k(<1s_x_<@6YY4ub
LEA@T|7zI4M$q7XoRCUJ@36=+y7qh~!2mOLa5zg&^41%^^Fi%+;BC=o|by^l+f|hf-+=PM%iwx%mY(7l)V1+UEcO9!g&CN%T*I00F#&0r%Gj%GD9FvBY
Ql0ssI200dcD
"""


if __name__ == '__main__':
    unittest.main()
