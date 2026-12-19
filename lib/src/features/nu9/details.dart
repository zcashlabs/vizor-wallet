part of 'screen.dart';

/// Closed by default on every still. Technical metrics, wire sizes, and
/// protocol verification checks live exclusively inside this disclosure and
/// the external gallery report.
class _TechnicalDetails extends StatefulWidget {
  const _TechnicalDetails(this.screen);
  final Nu9Screen screen;

  @override
  State<_TechnicalDetails> createState() => _TechnicalDetailsState();
}

class _TechnicalDetailsState extends State<_TechnicalDetails> {
  bool _open = false;

  Future<void> _toggle() async {
    setState(() => _open = !_open);
    final opened = _open;
    await WidgetsBinding.instance.endOfFrame;
    if (!mounted || _open != opened) return;
    if (opened) {
      final position = Scrollable.of(context).position;
      if (position.extentAfter > 0) {
        if (MediaQuery.disableAnimationsOf(context)) {
          position.jumpTo(position.maxScrollExtent);
        } else {
          await position.animateTo(
            position.maxScrollExtent,
            duration: const Duration(milliseconds: 200),
            curve: Curves.easeOut,
          );
        }
      }
    }
    if (mounted && _open == opened) {
      widget.screen.onDetailsChanged?.call(opened);
    }
  }

  @override
  Widget build(BuildContext context) {
    final d = widget.screen.data;
    final numbers = NumberFormat.decimalPattern(
      Localizations.localeOf(context).toLanguageTag(),
    );
    final owner = widget.screen.owner;
    final showDirectRows = owner == Account.bob;
    final showPirRows = owner == Account.carol;
    final height = d['height'] ?? (d['txid'] == null ? d['tip'] : null);
    return Column(
      mainAxisSize: MainAxisSize.min,
      children: [
        Semantics(
          expanded: _open,
          child: AppButton(
            key: widget.screen.detailsKey,
            variant: AppButtonVariant.ghost,
            size: AppButtonSize.medium,
            onPressed: _toggle,
            trailing: AppIcon(
              _open ? AppIcons.collapsed : AppIcons.expand,
              size: 16,
            ),
            child: Text(context.demo(DemoLabel.details)),
          ),
        ),
        if (_open)
          ReviewWrapCard(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (d['txid'] case final String txid)
                ReviewListRow(
                  label: context.demo(DemoLabel.tx),
                  value: truncatedTxid(txid),
                  copyText: txid,
                ),
              if (height != null)
                ReviewListRow(
                  label: context.demo(DemoLabel.block),
                  value: numbers.format(height),
                ),
              if (d['digest'] case final String digest)
                ReviewListRow(
                  label: context.demo(DemoLabel.fingerprint),
                  value: truncatedTxid(digest),
                  copyText: digest,
                ),
              if (d['registryHttp'] case final int count)
                ReviewListRow(
                  label: context.demo(DemoLabel.addressChecks),
                  value: numbers.format(count),
                ),
              if (d['discoveryRequests'] ?? d['pirRequests']
                  case final int count)
                ReviewListRow(
                  label: context.demo(DemoLabel.paymentChecks),
                  value: numbers.format(count),
                ),
              if (d['coinbaseExempt'] == true)
                ReviewListRow(
                  label: context.demo(DemoLabel.coinbaseCheck),
                  value: context.demo(DemoLabel.allowed),
                ),
              if (d['sentRecovered'] case final int count)
                ReviewListRow(
                  label: context.demo(DemoLabel.sentRecovered),
                  value: numbers.format(count),
                ),
              if (showDirectRows)
                if (d['directRawBytes'] case final int bytes)
                  ReviewListRow(
                    label: context.demo(DemoLabel.directDownloadBytes),
                    value: '${numbers.format(bytes)} B',
                  ),
              if (showDirectRows)
                if (d['directZstdBytes'] case final int bytes)
                  ReviewListRow(
                    label: context.demo(DemoLabel.compactDownloadBytes),
                    value: '${numbers.format(bytes)} B',
                  ),
              if (showDirectRows)
                if (d['directMs'] case final int ms)
                  ReviewListRow(
                    label: context.demo(DemoLabel.directTime),
                    value: '${numbers.format(ms)} ms',
                  ),
              if (showPirRows)
                if (d['pirWireBytes'] case final int bytes)
                  ReviewListRow(
                    label: context.demo(DemoLabel.lookupDownloadBytes),
                    value: '${numbers.format(bytes)} B',
                  ),
              if (showPirRows)
                if (d['pirStreamBytes'] case final int bytes)
                  ReviewListRow(
                    label: context.demo(DemoLabel.blockDownloadBytes),
                    value: '${numbers.format(bytes)} B',
                  ),
              if (showPirRows)
                if (d['pirMs'] case final int ms)
                  ReviewListRow(
                    label: context.demo(DemoLabel.lookupTime),
                    value: '${numbers.format(ms)} ms',
                  ),
            ],
          ),
      ],
    );
  }
}

class _Notice extends ConsumerWidget {
  const _Notice(this.screen);
  final Nu9Screen screen;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final hidden = ref.watch(privacyModeProvider);
    final held = _amount(screen.data['amount'] as int, hidden);
    return SendReviewContentColumn(
      title: context.demo(DemoLabel.refusedTitle),
      titleStyle: AppTypography.headlineLarge,
      children: [
        const _Symbol(AppIcons.shieldKeyhole),
        _Hint(context.demo(DemoLabel.refusedBody, held)),
        _TechnicalDetails(screen),
        _Action(screen, context.demo(DemoLabel.moveToProtected)),
      ],
    );
  }
}
