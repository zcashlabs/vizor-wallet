part of 'screen.dart';

class _Result extends ConsumerWidget {
  const _Result(this.screen);
  final Nu9Screen screen;

  @override
  Widget build(BuildContext context, WidgetRef ref) {
    final stage = screen.stage;
    final d = screen.data;
    final l = context.l10n;
    final hidden = ref.watch(privacyModeProvider);
    if (stage == Stage.history) {
      return _Home(screen, hidden);
    }
    if (stage == Stage.backup || stage == Stage.restore) {
      final (title, hint, action) = stage == Stage.backup
          ? (
              context.demo(DemoLabel.backupSaved),
              context.demo(DemoLabel.backupNote),
              null,
            )
          : (
              context.demo(DemoLabel.found, d['notes']),
              null,
              context.demo(DemoLabel.home),
            );
      return SendReviewContentColumn(
        title: title,
        titleStyle: AppTypography.headlineLarge,
        children: [
          _Symbol(stage == Stage.backup ? AppIcons.lock : AppIcons.checkCircle),
          if (hint != null) _Hint(hint),
          _TechnicalDetails(screen),
          if (action != null) _Action(screen, action),
        ],
      );
    }
    if (stage == Stage.burstMine) {
      return SendReviewContentColumn(
        title: context.demo(DemoLabel.syncIdleTitle),
        titleStyle: AppTypography.headlineLarge,
        children: [
          const _Symbol(AppIcons.wallet),
          _Hint(context.demo(DemoLabel.noPayments)),
        ],
      );
    }
    final amount = d['amount'] as int;
    if (stage == Stage.swept) {
      return SendReviewContentColumn(
        title: context.demo(DemoLabel.sweptTitle),
        titleStyle: AppTypography.headlineLarge,
        children: [
          const _Symbol(AppIcons.shieldKeyhole),
          _Amount(_amount(amount, hidden, incoming: true)),
          _Hint(context.demo(DemoLabel.sweptHint)),
          _TechnicalDetails(screen),
          _Action(screen, l.commonDone),
        ],
      );
    }
    final sent = stage == Stage.pay || stage == Stage.sendMixed;
    final hint = switch (stage) {
      Stage.incoming => context.demo(DemoLabel.directFound),
      Stage.receivedDirect ||
      Stage.directResult => context.demo(DemoLabel.directReceivedHint),
      Stage.receivedPir ||
      Stage.pirResult => context.demo(DemoLabel.pirReceivedHint),
      _ => null,
    };
    return SendReviewContentColumn(
      title: sent ? l.activityTitleSent : l.commonReceived,
      titleStyle: AppTypography.headlineLarge,
      children: [
        _Symbol(sent ? AppIcons.arrowTopRight : AppIcons.arrowBottomLeft),
        _Amount(_amount(amount, hidden, incoming: !sent)),
        if (sent)
          ReviewWrapCard(
            mainAxisSize: MainAxisSize.min,
            children: [
              if (stage == Stage.sendMixed)
                _Recipients(d, hidden: hidden)
              else
                ReviewListRow(
                  label: l.commonTo,
                  value: _addressPreview(d['recipient'] as String),
                ),
              ReviewListRow(
                label: l.commonNetworkFee,
                value: _amount(d['fee'] as int, hidden),
              ),
              ReviewListRow(
                label: l.activityReceiptStatus,
                value: l.commonCompleted,
                leadingIconName: AppIcons.checkCircle,
                valueColor: context.colors.text.positiveStrong,
              ),
            ],
          ),
        if (hint != null) _Hint(hint),
        _TechnicalDetails(screen),
        _Action(screen, l.commonDone),
      ],
    );
  }
}

class _Home extends StatelessWidget {
  const _Home(this.screen, this.hidden);
  final Nu9Screen screen;
  final bool hidden;

  @override
  Widget build(BuildContext context) {
    final d = screen.data;
    final l = context.l10n;
    final entries = <(String, String?, String, bool)>[
      for (final item in (d['history'] as List).reversed)
        if (item['kind'] == 'sent')
          (
            l.activityTitleSent,
            context.demo(
              DemoLabel.sentFeeBreakdown,
              _amount(item['value'] as int, hidden),
              _amount((item['fee'] as int?) ?? 0, hidden),
            ),
            '\u2212${_amount((item['total'] as int?) ?? (item['value'] as int), hidden)}',
            true,
          )
        else
          (
            l.commonReceived,
            null,
            _amount(item['value'] as int, hidden, incoming: true),
            false,
          ),
    ];
    return SendReviewContentColumn(
      title: context.demo(DemoLabel.balance),
      children: [
        _Amount(_amount(d['balance'] as int, hidden)),
        _Activity(entries: entries),
        _Hint(context.demo(DemoLabel.back)),
        _TechnicalDetails(screen),
      ],
    );
  }
}

class _Activity extends StatelessWidget {
  const _Activity({required this.entries});
  final List<(String, String?, String, bool)> entries;

  @override
  Widget build(BuildContext context) {
    final c = context.colors;
    return Column(
      crossAxisAlignment: CrossAxisAlignment.stretch,
      children: [
        Text(
          context.l10n.navActivity,
          style: AppTypography.headlineSmall.copyWith(color: c.text.accent),
        ),
        const SizedBox(height: AppSpacing.s),
        ReviewWrapCard(
          mainAxisSize: MainAxisSize.min,
          padding: const EdgeInsets.all(AppSpacing.sm),
          children: [
            if (entries.isEmpty) _Hint(context.demo(DemoLabel.noPayments)),
            for (final (label, subtitle, amount, outgoing) in entries)
              Row(
                children: [
                  AppIcon(
                    outgoing
                        ? AppIcons.arrowTopRight
                        : AppIcons.arrowBottomLeft,
                    size: 20,
                    color: c.icon.regular,
                  ),
                  const SizedBox(width: AppSpacing.s),
                  Expanded(
                    child: Column(
                      crossAxisAlignment: CrossAxisAlignment.start,
                      children: [
                        Text(
                          label,
                          style: AppTypography.bodyLarge.copyWith(
                            color: c.text.accent,
                          ),
                        ),
                        if (subtitle != null)
                          Text(
                            subtitle,
                            style: AppTypography.bodyMedium.copyWith(
                              color: c.text.primary,
                            ),
                          ),
                      ],
                    ),
                  ),
                  Text(
                    amount,
                    style: AppTypography.bodyLarge.copyWith(
                      color: outgoing ? c.text.accent : c.text.positiveStrong,
                    ),
                  ),
                ],
              ),
          ],
        ),
      ],
    );
  }
}
