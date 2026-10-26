/* SPDX-License-Identifier: MIT
 * Warframe-only experimental draw omission.
 * Included by kk_msc_futures.h; command side effects stay outside this gate.
 */
#include "kk_image_view.h"

static unsigned
msc_draw_skip_mode(const char *mode)
{
   if (mode && !strcmp(mode, "skip-until-ready")) return 1;
   if (mode && !strcmp(mode, "bounded")) return 2;
   return 0;
}

static void
msc_draw_skip_init(struct kk_device *dev)
{
   const char *app = dev->vk.physical->instance->app_info.app_name;
   const char *mode = getenv("LIMEN_KK_DRAW_SKIP");
   unsigned wait = debug_get_num_option("LIMEN_KK_DRAW_SKIP_WAIT_MS", 10);
   unsigned frames = debug_get_num_option("LIMEN_KK_DRAW_SKIP_MIN_FRAMES", 0);
   char saved_app[32], saved_mode[32];
   const char *path = getenv("LIMEN_KK_DRAW_POLICY_FILE");
   /* The app atomically writes this small data file from the title's explicit
    * preference. There is no executable text or arbitrary environment map. */
   FILE *file = path ? fopen(path, "r") : NULL;
   if (file) {
      unsigned saved_wait, saved_frames;
      if (fscanf(file, "%31s %31s %u %u", saved_app, saved_mode,
                 &saved_wait, &saved_frames) == 4 &&
          !strcmp(saved_app, "Warframe.x64.exe")) {
         mode = saved_mode; wait = saved_wait; frames = saved_frames;
      }
      fclose(file);
   }
   bool allowed = app && !strcmp(app, "Warframe.x64.exe");
   dev->msc->draw_skip_mode = allowed ? msc_draw_skip_mode(mode) : 0;
   dev->msc->draw_skip_wait_ms = MIN2(wait, 100);
   dev->msc->draw_skip_min_frames = frames == 2 ? 2 : 0;
   dev->msc->draw_frame_epoch = 1;
   fprintf(stderr, "LIMEN_DRAW_POLICY:allowed=%d mode=%u wait_ms=%u min_frames=%u\n",
      allowed, dev->msc->draw_skip_mode, dev->msc->draw_skip_wait_ms,
      dev->msc->draw_skip_min_frames);
}

static bool
msc_draw_target_seen(struct kk_image_view *view, uint32_t epoch, unsigned minimum)
{
   if (!view) return true;
   /* Serialized by the device MSC lock. A view must have been used in two
    * distinct guest-present epochs, not merely two draws or render passes. */
   if (view->draw_skip_epoch != epoch) {
      view->draw_skip_epoch = epoch;
      view->draw_skip_frames = MIN2(view->draw_skip_frames + 1, 2);
   }
   return view->draw_skip_frames >= minimum;
}

bool
kk_msc_draw_can_skip(struct kk_cmd_buffer *cmd)
{
   struct kk_msc_device *msc = kk_cmd_buffer_device(cmd)->msc;
   if (!msc || !msc->draw_skip_mode) return false;
   if (cmd->msc_meta_depth) return false;
   struct kk_graphics_state *gfx = &cmd->state.gfx;
   if (gfx->pipeline_statistics || gfx->occlusion.mode != MTL_VISIBILITY_RESULT_MODE_DISABLED ||
       gfx->xfb.enabled)
      return false;
   if (!msc->draw_skip_min_frames) return true;
   bool seen = true, attached = false;
   simple_mtx_lock(&msc->lock);
   uint32_t epoch = p_atomic_read(&msc->draw_frame_epoch);
   for (unsigned i = 0; i < gfx->render.color_att_count; ++i) {
      struct kk_image_view *view = gfx->render.color_att[i].iview;
      attached |= view != NULL;
      seen &= msc_draw_target_seen(view, epoch, msc->draw_skip_min_frames);
   }
   struct kk_image_view *depth = gfx->render.depth_att.iview;
   struct kk_image_view *stencil = gfx->render.stencil_att.iview;
   attached |= depth != NULL || stencil != NULL;
   seen &= msc_draw_target_seen(depth, epoch, msc->draw_skip_min_frames);
   seen &= msc_draw_target_seen(stencil, epoch, msc->draw_skip_min_frames);
   simple_mtx_unlock(&msc->lock);
   return attached && seen;
}

bool
kk_msc_draw_ready(struct kk_cmd_buffer *cmd, bool may_skip)
{
   struct kk_device *dev = kk_cmd_buffer_device(cmd);
   if (!dev->msc || !dev->msc->draw_skip_mode) return true;
   struct kk_future *pending[MESA_SHADER_STAGES];
   unsigned count = 0;
   for (unsigned i = 0; i < MESA_SHADER_STAGES; ++i) {
      struct kk_shader *shader = cmd->state.shaders[i];
      if (i == MESA_SHADER_COMPUTE || !shader || !shader->future) continue;
      struct kk_future *job = shader->future;
      int32_t result;
      if (kk_future_ready_result(job, &result)) {
         if (result < 0) {
            vk_command_buffer_set_error(&cmd->vk, VK_ERROR_DEVICE_LOST);
            vk_device_set_lost(&dev->vk, "failed graphics pipeline cannot be skipped");
            return false;
         }
         continue;
      }
      kk_future_prioritize(job);
      bool duplicate = false;
      for (unsigned j = 0; j < count; ++j) duplicate |= pending[j] == job;
      if (!duplicate) pending[count++] = job;
   }
   if (!count || !may_skip) return true;
   struct kk_msc_future_data *wait_data = pending[0]->data;
   int64_t wait_started = os_time_get_nano();
   struct timespec deadline;
   clock_gettime(CLOCK_REALTIME, &deadline);
   if (dev->msc->draw_skip_mode == 2) {
      deadline.tv_nsec += dev->msc->draw_skip_wait_ms * 1000000L;
      deadline.tv_sec += deadline.tv_nsec / 1000000000L;
      deadline.tv_nsec %= 1000000000L;
   }
   unsigned unfinished = 0;
   for (unsigned i = 0; i < count; ++i) {
      int32_t result;
      bool ready = dev->msc->draw_skip_mode == 2 ?
         kk_future_wait_until(pending[i], &deadline, &result) :
         kk_future_ready_result(pending[i], &result);
      if (ready && result < 0) {
         if (dev->msc->draw_skip_mode == 2)
            msc_future_event(wait_data, "wait", result, os_time_get_nano() - wait_started);
         vk_command_buffer_set_error(&cmd->vk, VK_ERROR_DEVICE_LOST);
         vk_device_set_lost(&dev->vk, "failed graphics pipeline cannot be skipped");
         return false;
      }
      if (!ready) pending[unfinished++] = pending[i];
   }
   if (dev->msc->draw_skip_mode == 2)
      msc_future_event(wait_data, "wait", unfinished ? VK_NOT_READY : VK_SUCCESS,
                        os_time_get_nano() - wait_started);
   if (!unfinished) return true;
   for (unsigned i = 0; i < unfinished; ++i) {
      struct kk_msc_future_data *data = pending[i]->data;
      uint64_t zero = 0, now = os_time_get_nano();
      if (__atomic_compare_exchange_n(&data->first_skip_ns, &zero, now, false,
                                       __ATOMIC_ACQ_REL, __ATOMIC_ACQUIRE))
         msc_future_event(data, "first-skip", VK_NOT_READY, 0);
      __atomic_fetch_add(&data->skipped_draws, 1, __ATOMIC_RELAXED);
   }
   return false;
}
