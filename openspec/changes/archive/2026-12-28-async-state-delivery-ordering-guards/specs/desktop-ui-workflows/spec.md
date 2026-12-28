# Delta Spec: desktop-ui-workflows

## ADDED Requirements

### Requirement: Stale async completions and out-of-order snapshots never regress newer local state
应用 SHALL 为每次派发的画像保存分配严格单调递增的 `updated_at` 并在派发时把最新画像同步镜像到内存；后台快照中的画像只在不早于最新已派发保存时间戳且不早于当前内存画像时间戳时才应用。三个后台列表刷新通道 SHALL 各自携带单调 `refresh_id` 并忽略早于本通道已应用最大 `refresh_id` 的字段更新。快照更新卡片列表后，`review_queue` 与 `current_review` MUST 移除已不在当前 `cards` 中的卡片。

#### Scenario: Late older profile save completion cannot revert newer model or voice preference
- **WHEN** 用户连续快速触发多个画像偏好 setter（内存已乐观更新为最新值），随后一个携带更旧 `updated_at` 与旧模型名的 `ProfileSaved` 事件晚到
- **THEN** 内存画像的模型/音色等字段保持新值不被回滚，同 key 提示正常去重且不破坏触发刷新的行为

#### Scenario: Older out-of-order background snapshot list refresh cannot overwrite newer list state
- **WHEN** 同一快照通道先后派发两个刷新请求（序号 N 与 N+1），N+1 先到达应用后序号 N 的旧快照才到达
- **THEN** 序号 N 的旧快照不覆盖 `cards`/`items`/`plan` 等字段（`SnapshotLoaded` 仅递增完成计数 `snapshot_seq`），状态保持较新结果

#### Scenario: Deleted card never remains or resurrects in active review queue after snapshot refresh
- **WHEN** 复习队列中原本含有某卡片，而随后应用的最新卡片列表快照已不含该卡片
- **THEN** 该卡片立即从 `review_queue` 中剔除，且若 `current_review` 正指向它则同步更新或清空；后续旧序号快照携带该卡片也不能使其复活
