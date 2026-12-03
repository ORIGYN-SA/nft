mod upload_garbage_collector;

pub(crate) fn start() {
    upload_garbage_collector::start_job();
    // Chunks freed before an upgrade are still queued for deletion.
    crate::built_in_storage::start_release_job();
}
