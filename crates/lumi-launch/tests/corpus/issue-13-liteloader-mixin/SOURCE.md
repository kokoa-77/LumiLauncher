# issue #13/#14：带 LiteLoader 的 1.8.9 实例，Mixin 0.5.3 抢先初始化

- 来源：公开 issue `kokoa-77/LumiLauncher` #13（日志行）、#14（版本描述里的库和启动器的 `loader` 字段），Lumi 0.8.3；issue 作者已把游戏目录写成 `<game-dir>`，无玩家名
- 脱敏：未再处理（原文就没有个人信息）；`game.log` 是 issue 正文里贴出的日志行原样摘录，不是完整日志
- 内容：1.8.9，Forge 11.15.1.1902 + LiteLoader 1.8.9-SNAPSHOT + OptiFine HD U M5；LiteLoader 自带的 SpongePowered Mixin 0.5.3 先于 EntityCulling 自带的 Mixin 初始化，EntityCulling 的 5 个 mixin 全部报 `Unsupported mixin class version 52`；摘掉 LiteLoader 后正常。版本描述里的库：`com.mumfrey:liteloader:1.8.9-SNAPSHOT`，主类参数里的 tweak 类 `com.mumfrey.liteloader.launch.LiteLoaderTweaker`
- 用途：#13：这些日志加 LiteLoader 时，诊断给出「Mixin 运行时版本冲突」并把 LiteLoader 列为可疑；#14：`auxiliaryLoaders` 里有 LiteLoader
