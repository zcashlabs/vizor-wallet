part of 'screen.dart';

class _Review extends StatelessWidget {
  const _Review(this.screen);
  final Nu9Screen screen;

  @override
  Widget build(BuildContext context) {
    final stage = screen.stage;
    final d = screen.data;
    final l = context.l10n;
    final fee = d['fee'] as int;
    final feeRow = ReviewListRow(label: l.commonNetworkFee, value: _draft(fee));
    if (stage == Stage.sweepReview) {
      final net = d['amount'] as int;
      final gross = d['grossAmount'] as int;
      return SendReviewContentColumn(
        title: context.demo(DemoLabel.reviewProtection),
        titleStyle: AppTypography.headlineLarge,
        children: [
          const _Symbol(AppIcons.shieldKeyhole),
          _Amount(_draft(gross)),
          ReviewWrapCard(
            mainAxisSize: MainAxisSize.min,
            children: [
              feeRow,
              const ReviewWrapDivider(),
              ReviewListRow(
                label: context.demo(DemoLabel.protectedLabel),
                labelColor: context.colors.text.accent,
                value: _draft(net),
              ),
            ],
          ),
          _Action(screen, context.demo(DemoLabel.moveToProtected)),
        ],
      );
    }
    final mixed = stage == Stage.quote;
    final amount = mixed
        ? (d['pq'] as int) + (d['pirAmount'] as int)
        : d['amount'] as int;
    final total = amount + fee;
    return SendReviewContentColumn(
      title: l.sendPaymentRequestReviewPayment,
      titleStyle: AppTypography.headlineLarge,
      children: [
        if (!mixed) _Amount(_draft(amount)),
        ReviewWrapCard(
          mainAxisSize: MainAxisSize.min,
          children: [
            if (mixed)
              _Recipients(d, hidden: false)
            else ...[
              ReviewListRow(
                label: l.commonTo,
                value: _addressPreview(d['recipient'] as String),
              ),
              const _Verified(),
            ],
            if (mixed) _FeeBreakdown(screen) else feeRow,
            const ReviewWrapDivider(),
            ReviewListRow(
              label: l.commonTotal,
              labelColor: context.colors.text.accent,
              value: _draft(total),
            ),
          ],
        ),
        if (mixed) _Hint(context.demo(DemoLabel.feeHint)),
        _Action(screen, l.homeSend),
      ],
    );
  }
}

class _Verified extends StatelessWidget {
  const _Verified();
  @override
  Widget build(BuildContext context) {
    final tone = context.colors.text.positiveStrong;
    return Row(
      mainAxisAlignment: MainAxisAlignment.center,
      children: [
        AppIcon(AppIcons.checkCircle, size: 18, color: tone),
        const SizedBox(width: AppSpacing.xs),
        Text(
          context.demo(DemoLabel.verified),
          style: AppTypography.bodyMediumStrong.copyWith(color: tone),
        ),
      ],
    );
  }
}

class _Recipients extends StatelessWidget {
  const _Recipients(this.data, {required this.hidden});
  final Evidence data;
  final bool hidden;

  @override
  Widget build(BuildContext context) {
    final colors = context.colors;
    Widget recipient(int index, String label, int amount) => Padding(
      padding: const EdgeInsets.only(right: AppSpacing.xxs),
      child: Row(
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  context.demo(DemoLabel.recipient, index),
                  style: AppTypography.bodyMedium.copyWith(
                    color: colors.text.primary,
                  ),
                ),
                Text(
                  label,
                  style: AppTypography.bodySmall.copyWith(
                    color: colors.text.secondary,
                  ),
                ),
              ],
            ),
          ),
          Text(
            _amount(amount, hidden),
            style: AppTypography.bodyMediumStrong.copyWith(
              color: colors.text.accent,
            ),
          ),
        ],
      ),
    );
    return Column(
      children: [
        recipient(1, context.demo(DemoLabel.directWallet), data['pq'] as int),
        const SizedBox(height: AppSpacing.md),
        recipient(
          2,
          context.demo(DemoLabel.privateLookupWallet),
          data['pirAmount'] as int,
        ),
      ],
    );
  }
}

class _FeeBreakdown extends StatefulWidget {
  const _FeeBreakdown(this.screen);
  final Nu9Screen screen;

  @override
  State<_FeeBreakdown> createState() => _FeeBreakdownState();
}

class _FeeBreakdownState extends State<_FeeBreakdown> {
  bool _open = false;

  @override
  Widget build(BuildContext context) {
    final quote = widget.screen.data;
    final label = context.demo(DemoLabel.breakdown);
    final feePerOutput = _draft(mixedFeePerOutput(quote));
    return Column(
      children: [
        ReviewListRow(
          key: widget.screen.feeKey,
          label: context.l10n.commonNetworkFee,
          value: _draft(quote['fee'] as int),
          trailingIconName: AppIcons.help,
          trailingIconTooltip: label,
          onPressed: () {
            setState(() => _open = !_open);
            if (_open) widget.screen.onFeeOpened?.call();
          },
        ),
        if (_open) ...[
          const Padding(
            padding: EdgeInsets.symmetric(vertical: AppSpacing.sm),
            child: ReviewWrapDivider(),
          ),
          Align(
            alignment: AlignmentDirectional.centerStart,
            child: Text(
              label,
              style: AppTypography.bodyMediumStrong.copyWith(
                color: context.colors.text.accent,
              ),
            ),
          ),
          const SizedBox(height: AppSpacing.xs),
          for (final item in [
            context.demo(DemoLabel.recipient, 1),
            context.demo(DemoLabel.recipient, 2),
            context.demo(DemoLabel.shieldedChange),
          ])
            ReviewListRow(label: item, value: feePerOutput),
          if ((quote['inputLogical'] as int?) case final int inputs
              when inputs > 0)
            ReviewListRow(
              label: context.demo(DemoLabel.fundingInput),
              value: _draft(inputs * (quote['marginal'] as int)),
            ),
        ],
      ],
    );
  }
}
