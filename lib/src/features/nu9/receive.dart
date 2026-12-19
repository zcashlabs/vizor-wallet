part of 'screen.dart';

class _Receive extends StatefulWidget {
  const _Receive(this.screen);
  final Nu9Screen screen;

  @override
  State<_Receive> createState() => _ReceiveState();
}

class _ReceiveState extends State<_Receive> {
  Nu9Screen get screen => widget.screen;
  late List<String> _parts;
  late KeystoneQrSizing _sizing;

  @override
  void initState() {
    super.initState();
    _loadCode();
  }

  @override
  void didUpdateWidget(_Receive oldWidget) {
    super.didUpdateWidget(oldWidget);
    if (screen.stage != oldWidget.screen.stage ||
        !identical(screen.data, oldWidget.screen.data)) {
      _loadCode();
    }
  }

  void _loadCode() {
    if (!screen.stage.isQr) return;
    _parts = List<String>.unmodifiable(screen.data['frames'] as List);
    _sizing = KeystoneQrSizing.fromParts(_parts);
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    final text = receiveText(screen.stage, screen.data);
    final title = context.demo(DemoLabel.receive, _ticker);
    final size = _sizing.sizeForPattern(
      360,
      MediaQuery.devicePixelRatioOf(context),
    );
    return SizedBox(
      width: math.max(AppWindowSizing.contentAreaMaxWidth, size),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        children: [
          Text(
            title,
            textAlign: TextAlign.center,
            style: AppTypography.headlineLarge.copyWith(
              color: context.colors.text.accent,
            ),
          ),
          const SizedBox(height: AppSpacing.xs),
          _Hint(context.demo(DemoLabel.longNote)),
          const SizedBox(height: AppSpacing.sm),
          KeystoneSigningQr(
            phase: KeystonePcztQrStagePhase.ready,
            urParts: _parts,
            error: null,
            focusTitle: title,
            caption: _Hint(context.demo(DemoLabel.animated)),
          ),
          const SizedBox(height: AppSpacing.xs),
          Row(
            children: [
              Expanded(flex: 4, child: _CopyButton(screen)),
              const SizedBox(width: AppSpacing.s),
              Expanded(
                flex: 3,
                child: AppButton(
                  key: screen.shareKey,
                  expand: true,
                  variant: AppButtonVariant.secondary,
                  onPressed: () => _share(context, text),
                  leading: const AppIcon(AppIcons.share, size: 18),
                  child: Text(l.receiveRequestShare),
                ),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Future<void> _share(BuildContext context, String text) async {
    try {
      final result = await screen.share(ShareParams(text: text));
      if (context.mounted && result.status != ShareResultStatus.dismissed) {
        showAppToast(
          context,
          context.demo(DemoLabel.shareReady),
          iconName: AppIcons.share,
        );
      }
    } catch (_) {
      if (context.mounted) {
        showAppToast(context, context.demo(DemoLabel.shareFailed));
      }
    }
  }
}

class _CopyButton extends StatelessWidget {
  const _CopyButton(this.screen);
  final Nu9Screen screen;

  Future<void> _copy(BuildContext context, String confirmation) async {
    try {
      await Clipboard.setData(
        ClipboardData(text: receiveText(screen.stage, screen.data)),
      );
    } catch (_) {
      if (context.mounted) {
        showAppToast(context, context.demo(DemoLabel.copyFailed));
      }
      return;
    }
    if (!context.mounted) return;
    showAppToast(context, confirmation);
    screen.onCopied();
  }

  @override
  Widget build(BuildContext context) {
    final l = context.l10n;
    return AppButton(
      key: screen.copyKey,
      expand: true,
      leading: const AppIcon(AppIcons.copy, size: 18),
      onPressed: () => _copy(context, l.receiveRequestLinkCopied),
      child: Text(l.receiveRequestCopyRequestLink),
    );
  }
}
