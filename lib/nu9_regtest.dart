// Alternate Linux entry point. Production builds never import the NU9 driver.
import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:crypto/crypto.dart';
import 'package:flutter/material.dart';
import 'package:flutter_riverpod/flutter_riverpod.dart';
import 'package:flutter_svg/flutter_svg.dart';
import 'package:share_plus/share_plus.dart';
import 'package:window_manager/window_manager.dart';

import 'app.dart' show initializeZcashWalletRuntime;
import 'src/core/l10n/app_language.dart';
import 'src/core/l10n/locale_typography.dart';
import 'src/core/logging/log_redaction.dart';
import 'src/core/profile_pictures.dart';
import 'src/core/theme/app_theme_host.dart';
import 'src/core/theme/legacy_material_theme.dart';
import 'src/core/widgets/app_icon.dart';
import 'src/features/nu9/copy.dart';
import 'src/features/nu9/flow.dart';
import 'src/features/nu9/screen.dart';
import 'src/features/nu9/wallet.dart';
import 'src/providers/privacy_mode_provider.dart';

/// The disposable installation does not read or change the host's keyring.
class RegtestPrivacy extends PrivacyModeNotifier {
  @override
  bool build() => false;
  @override
  Future<void> toggle() async {
    state = !state;
  }
}

Future<void> main() async {
  checkRegtest();
  installLogRedaction();
  await initializeZcashWalletRuntime();
  await windowManager.setSize(const Size(1620, 1080));
  await windowManager.setPosition(Offset.zero);
  final catalog = DemoCopy.parse(
    await File.fromUri(
      File(Platform.resolvedExecutable).parent.uri.resolve('libexec/nu9.json'),
    ).readAsString(),
  );
  final wallet = await Nu9Wallet.open();
  runApp(
    ProviderScope(
      overrides: [privacyModeProvider.overrideWith(RegtestPrivacy.new)],
      child: DemoCopy(
        catalog: catalog,
        child: MaterialApp(
          debugShowCheckedModeBanner: false,
          supportedLocales: appSupportedLocales(),
          localizationsDelegates: appLocalizationsDelegates,
          theme: buildLegacyDarkTheme(),
          builder: (_, child) => AppThemeHost(
            themeMode: ThemeMode.dark,
            child: LocaleTypography(child: child!),
          ),
          home: _Session(wallet),
        ),
      ),
    ),
  );
}

class _Session extends StatefulWidget {
  const _Session(this.wallet);
  final Nu9Wallet wallet;
  @override
  State<_Session> createState() => _SessionState();
}

class _SessionState extends State<_Session> {
  int _case = 0;
  int _step = -1;
  bool _busy = false;
  bool _failed = false;
  bool _copied = false;
  Timer? _timer;
  GlobalKey _action = GlobalKey();
  GlobalKey _copy = GlobalKey();
  final _share = GlobalKey();
  final _details = GlobalKey();
  final _feeRow = GlobalKey();
  Evidence? _data;

  @override
  void initState() {
    super.initState();
    unawaited(_warmupAndStart());
  }

  Future<void> _warmupAndStart() async {
    // Precache every avatar PNG and SVG symbol used across the 5 cases so no
    // state transition ever shows a 1-frame missing-asset pop-in (N4).
    WidgetsBinding.instance.addPostFrameCallback((_) async {
      if (!mounted) return;
      for (final account in Account.values) {
        final opt = findProfilePictureOption(account.avatar);
        if (opt != null) {
          await precacheImage(AssetImage(opt.assetPath), context);
        }
      }
      for (final name in const [
        AppIcons.arrowTopRight,
        AppIcons.arrowBottomLeft,
        AppIcons.checkCircle,
        AppIcons.shieldKeyhole,
        AppIcons.lock,
        AppIcons.importWallet,
        AppIcons.wallet,
        AppIcons.copy,
        AppIcons.share,
        AppIcons.expand,
        AppIcons.collapsed,
        AppIcons.help,
        AppIcons.eye,
        AppIcons.eyeClosed,
        AppIcons.chevronForward,
      ]) {
        final loader = SvgAssetLoader('assets/icons/$name.svg');
        await svg.cache.putIfAbsent(
          loader.cacheKey(null),
          () => loader.loadBytes(null),
        );
      }
      const logoLoader = SvgAssetLoader('assets/icons/vizor_logo.svg');
      await svg.cache.putIfAbsent(
        logoLoader.cacheKey(null),
        () => logoLoader.loadBytes(null),
      );
      if (mounted) unawaited(_advance());
    });
  }

  @override
  void dispose() {
    _timer?.cancel();
    super.dispose();
  }

  List<int> _center(GlobalKey key, {bool trailingIcon = false}) {
    final box = key.currentContext!.findRenderObject()! as RenderBox;
    final local = trailingIcon
        ? Offset(box.size.width - 16, box.size.height / 2)
        : box.size.center(Offset.zero);
    final point =
        box.localToGlobal(local) *
        View.of(key.currentContext!).devicePixelRatio;
    return [point.dx.round(), point.dy.round()];
  }

  Future<void> _advance() async {
    if (_busy || _failed) return;
    _timer?.cancel();
    setState(() => _busy = true);
    var index = _case;
    var step = _step + 1;
    if (step == Scenario.values[index].steps.length) {
      index += 1;
      step = 0;
    }
    try {
      if (index == Scenario.values.length) {
        await widget.wallet.close();
        stdout.writeln('NU9_DONE');
        await stdout.flush();
        exit(0);
      }
      final scenario = Scenario.values[index];
      final stage = scenario.steps[step];
      final data = await widget.wallet.perform(scenario, stage);
      if (!mounted) return;
      setState(() {
        _case = index;
        _step = step;
        _data = data;
        _busy = false;
        _copied = false;
        _action = GlobalKey();
        _copy = GlobalKey();
      });
      await WidgetsBinding.instance.endOfFrame;
      if (!mounted) return;
      final payload = paymentPayload(stage, data);
      final evidence = {
        'case': scenario.id,
        'step': step,
        'stage': stage.name,
        'owner': scenario.owner(stage).name,
        if (!stage.automatic && _action.currentContext != null)
          'action': _center(_action),
        if (stage.hasCopy) 'copy': _center(_copy),
        if (stage.isQr) 'share': _center(_share),
        if (_details.currentContext != null) 'details': _center(_details),
        if (stage == Stage.quote)
          'feeInfo': _center(_feeRow, trailingIcon: true),
        'last': step == scenario.steps.length - 1,
        if (payload != null) 'qrSha256': sha256.convert(payload).toString(),
        for (final key in const [
          'tip',
          'tipHash',
          'height',
          'txid',
          'funding',
          'amount',
          'grossAmount',
          'balance',
          'fee',
          'bytes',
          'keyBytes',
          'rawReceiverBytes',
          'rawReceiverUrParts',
          'uriUrParts',
          'uriBytes',
          'bech32mChars',
          'bech32mRegtestChars',
          'registered',
          'pending',
          'outputs',
          'logical',
          'ironwoodLogical',
          'inputLogical',
          'marginal',
          'extra',
          'pq',
          'pirAmount',
          'change',
          'variant',
          'erased',
          'refused',
          'rejected',
          'coinbaseExempt',
          'receivedCount',
          'receivedPayments',
          'changeNotes',
          'sentRecovered',
          'sentAmount',
          'sentFee',
          'transactions',
          'notes',
          'expectedNotes',
          'pirRequests',
          'registryHttp',
          'discoveryRequests',
          'pirWireBytes',
          'pirStreamBytes',
          'pirTotalBytes',
          'pirQueries',
          'pirMs',
          'pirFound',
          'rawWireBytes',
          'zstdWireBytes',
          'directRawBytes',
          'directZstdBytes',
          'directMs',
          'directFound',
          'burstStart',
          'burstEnd',
          'burstBlocks',
          'burstTxs',
          'burstActions',
          'deliveryLen',
        ])
          if (data.containsKey(key)) key: data[key],
      };
      stdout.writeln(
        'NU9_FRAME ${jsonEncode(evidence)}',
      ); // l10n-ignore: runner protocol
      if (stage.automatic) {
        _timer = Timer(const Duration(milliseconds: 3400), _advance);
      }
    } catch (error, trace) {
      stderr.writeln(
        'NU9_FAILED ${error.runtimeType} at $index / $step\n$trace', // l10n-ignore: runner diagnostic
      );
      if (mounted) setState(() => _failed = true);
    }
  }

  @override
  Widget build(BuildContext context) {
    if (_failed) {
      return Scaffold(
        body: Center(child: Text(context.demo(DemoLabel.stopped))),
      );
    }
    if (_data == null) {
      return const Scaffold(body: Center(child: CircularProgressIndicator()));
    }
    return Nu9Screen(
      scenario: Scenario.values[_case],
      step: _step,
      data: _data!,
      onNext: _advance,
      actionKey: _action,
      copyKey: _copy,
      shareKey: _share,
      detailsKey: _details,
      onDetailsChanged: (open) {
        final changed = {'open': open, 'control': _center(_details)};
        stdout.writeln('NU9_DETAILS ${jsonEncode(changed)}');
      },
      feeKey: _feeRow,
      onFeeOpened: () {
        WidgetsBinding.instance.addPostFrameCallback((_) {
          if (mounted) {
            stdout.writeln('NU9_FEE ${jsonEncode(_center(_action))}');
          }
        });
      },
      copied: _copied,
      share: SharePlus.instance.share,
      onCopied: () {
        setState(() => _copied = true);
        stdout.writeln(
          'NU9_COPIED ${Scenario.values[_case].steps[_step].name}',
        );
      },
      busy: _busy,
    );
  }
}
