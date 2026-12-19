part of 'screen.dart';

class _Progress extends StatelessWidget {
  const _Progress(this.screen);
  final Nu9Screen screen;

  @override
  Widget build(BuildContext context) {
    final stage = screen.stage;
    if (stage == Stage.wipe || stage == Stage.offline || stage == Stage.burst) {
      return SendReviewContentColumn(
        title: context.demo(DemoLabel.welcome),
        titleStyle: AppTypography.headlineLarge,
        children: [
          const _Symbol(AppIcons.importWallet),
          _Hint(context.demo(DemoLabel.importHint)),
          AppButton(
            key: stage == Stage.burst ? screen.actionKey : null,
            expand: true,
            onPressed: stage == Stage.burst ? screen.onNext : null,
            child: Text(context.demo(DemoLabel.restoreAction)),
          ),
        ],
      );
    }
    final (title, hint) = switch (stage) {
      Stage.restoring => (DemoLabel.restoring, DemoLabel.checking),
      Stage.sweeping => (DemoLabel.sweeping, null),
      Stage.syncDirect => (DemoLabel.syncingDirect, null),
      Stage.syncPir => (DemoLabel.syncingPir, null),
      _ => throw StateError('Unexpected progress stage $stage'),
    };
    return SendReviewContentColumn(
      title: context.demo(title),
      titleStyle: AppTypography.headlineLarge,
      children: [
        const Center(child: _Spinner()),
        if (hint != null) _Hint(context.demo(hint)),
      ],
    );
  }
}
