// SPDX-License-Identifier: GPL-2.0-or-later

//! Native Metal batch-pipeline witnesses. Compressed inputs are generated in
//! the test; CPU decoding through the independent host queue is the reference.

#![cfg(feature = "gpu-tests")]

use std::ffi::{c_int, c_ulong};
use std::sync::Arc;

use xenora_metal::NativeCompute;
use xenora_streaming::dstorage::{
    Compression, SourceType, StorageCompletion, StorageFactory, StorageQueueDesc, StorageRequest,
};
use xenora_streaming::gpu_pipeline::{
    GpuBatchCancellation, GpuBatchError, StorageGpuBatchCompletion,
};
use xenora_streaming::queue::Priority;

const KIB: usize = 1024;

#[link(name = "z")]
unsafe extern "C" {
    fn compressBound(source_len: c_ulong) -> c_ulong;
    fn compress2(
        dest: *mut u8,
        dest_len: *mut c_ulong,
        source: *const u8,
        source_len: c_ulong,
        level: c_int,
    ) -> c_int;
}

fn zlib_encode(source: &[u8], level: c_int) -> Vec<u8> {
    let source_len = source.len() as c_ulong;
    // SAFETY: compressBound accepts a scalar length and has no pointers.
    let mut capacity = unsafe { compressBound(source_len) };
    let mut compressed = vec![0; capacity as usize];
    // SAFETY: source and destination are separate live allocations, and the
    // destination covers the documented maximum length returned by zlib.
    let status = unsafe {
        compress2(
            compressed.as_mut_ptr(),
            &mut capacity,
            source.as_ptr(),
            source_len,
            level,
        )
    };
    assert_eq!(status, 0);
    compressed.truncate(capacity as usize);
    compressed
}

fn deflate_encode(source: &[u8], level: c_int) -> Vec<u8> {
    let wrapped = zlib_encode(source, level);
    assert_eq!(wrapped[1] & 0x20, 0);
    wrapped[2..wrapped.len() - 4].to_vec()
}

fn lz4_run(decoded_len: usize, symbol: u8, tail: [u8; 5]) -> (Vec<u8>, Vec<u8>) {
    assert!(decoded_len >= 25);
    let match_len = decoded_len - 6;
    let extension = match_len - 19;
    let mut compressed = vec![0x1f, symbol, 1, 0];
    compressed.extend(std::iter::repeat_n(255, extension / 255));
    compressed.push((extension % 255) as u8);
    compressed.push(0x50);
    compressed.extend_from_slice(&tail);
    let mut original = vec![symbol; decoded_len - 5];
    original.extend_from_slice(&tail);
    (compressed, original)
}

fn uncompressed_lz4_frame(payload: &[u8]) -> Vec<u8> {
    let mut frame = Vec::from([0x04, 0x22, 0x4d, 0x18, 0x60, 0x40, 0x82]);
    frame.extend_from_slice(&(payload.len() as u32 | 0x8000_0000).to_le_bytes());
    frame.extend_from_slice(payload);
    frame.extend_from_slice(&0u32.to_le_bytes());
    frame
}

fn patterned(len: usize, seed: usize) -> Vec<u8> {
    (0..len)
        .map(|index| ((index / 17) ^ (index / 1021) ^ (seed * 37)) as u8)
        .collect()
}

fn memory_request(
    encoded: Vec<u8>,
    compression: Compression,
    decoded_len: usize,
    tag: u64,
) -> StorageRequest {
    let len = encoded.len();
    StorageRequest::memory(Arc::from(encoded), 0, len, compression, decoded_len)
        .with_cancellation_tag(tag)
}

fn memory_queue(
    factory: &mut StorageFactory,
    priority: Priority,
    capacity: usize,
) -> xenora_streaming::dstorage::StorageQueueId {
    factory
        .create_queue(StorageQueueDesc {
            source_type: SourceType::Memory,
            capacity,
            priority,
        })
        .unwrap()
}

fn mixed_case(index: usize, decoded_len: usize) -> (Vec<u8>, Compression, Vec<u8>) {
    match index % 4 {
        0 => {
            let original = patterned(decoded_len, index);
            (original.clone(), Compression::None, original)
        }
        1 => {
            let original = patterned(decoded_len, index);
            (zlib_encode(&original, 6), Compression::Zlib, original)
        }
        2 => {
            let original = patterned(decoded_len, index);
            (deflate_encode(&original, 9), Compression::Deflate, original)
        }
        _ => {
            let (encoded, original) =
                lz4_run(decoded_len, index as u8, [0, 255, 128, index as u8, 41]);
            (encoded, Compression::Lz4Block, original)
        }
    }
}

fn completed_batch(
    batch: StorageGpuBatchCompletion,
) -> (
    xenora_metal::UmaSharedBuffer,
    Vec<xenora_streaming::gpu_pipeline::GpuBatchRequestResult>,
) {
    let StorageGpuBatchCompletion::Completed {
        output, results, ..
    } = batch
    else {
        panic!("expected completed GPU batch")
    };
    (output, results)
}

#[test]
fn gpu_batch_decodes_four_megabytes_bit_exactly() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 128);
    let mut expected = Vec::new();
    for index in 0..32 {
        let (encoded, compression, original) = mixed_case(index, 128 * KIB);
        expected.push(original);
        factory
            .enqueue_request(
                queue,
                memory_request(encoded, compression, 128 * KIB, index as u64 + 1),
            )
            .unwrap();
    }
    assert_eq!(factory.submit(queue).unwrap(), 32);

    let batch = factory
        .process_next_gpu_batch(&context, 64, None)
        .unwrap()
        .expect("ready GPU batch");
    let (output, results) = completed_batch(batch);
    assert_eq!(results.len(), 32);
    for (index, item) in results.iter().enumerate() {
        let range = *item.result.as_ref().expect("request must decode");
        assert_eq!(range.len, 128 * KIB);
        assert_eq!(
            &output.as_bytes()[range.offset..range.offset + range.len],
            expected[index].as_slice(),
            "request {index} must be bit exact"
        );
    }
    assert_eq!(factory.pending_source_bytes(), 0);
    assert_eq!(factory.pending_output_bytes(), 0);
    assert!(factory.process_next().is_none());
}

#[test]
fn gpu_batch_matches_cpu_reference_decoder_on_large_streams() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut gpu_factory = StorageFactory::new();
    let gpu_queue = memory_queue(&mut gpu_factory, Priority::Normal, 128);
    let mut cpu_factory = StorageFactory::new();
    let cpu_queue = memory_queue(&mut cpu_factory, Priority::Normal, 128);
    let mut expected = Vec::new();

    for index in 0..8 {
        let (encoded, compression, _) = mixed_case(index + 1, 192 * KIB);
        let encoded_len = encoded.len();
        let shared: Arc<[u8]> = Arc::from(encoded);
        let request =
            StorageRequest::memory(Arc::clone(&shared), 0, encoded_len, compression, 192 * KIB);
        gpu_factory
            .enqueue_request(gpu_queue, request.clone())
            .unwrap();
        cpu_factory.enqueue_request(cpu_queue, request).unwrap();
    }
    gpu_factory.submit(gpu_queue).unwrap();
    cpu_factory.submit(cpu_queue).unwrap();
    while let Some(completion) = cpu_factory.process_next() {
        let StorageCompletion::Request { result, .. } = completion else {
            panic!("only requests were enqueued")
        };
        expected.push(result.expect("CPU reference decode"));
    }

    let batch = gpu_factory
        .process_next_gpu_batch(&context, 64, None)
        .unwrap()
        .expect("ready GPU batch");
    let (output, results) = completed_batch(batch);
    for (index, item) in results.iter().enumerate() {
        let range = *item.result.as_ref().expect("GPU decode");
        assert_eq!(
            &output.as_bytes()[range.offset..range.offset + range.len],
            expected[index].as_slice(),
            "GPU output must equal CPU reference for request {index}"
        );
    }
}

#[test]
fn priority_selected_queue_batches_before_older_normal_work() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut factory = StorageFactory::new();
    let normal = memory_queue(&mut factory, Priority::Normal, 128);
    let high = memory_queue(&mut factory, Priority::High, 128);
    for (queue, seed, tag) in [(normal, 40, 40), (high, 80, 80)] {
        let (encoded, compression, _) = mixed_case(seed, 16 * KIB);
        factory
            .enqueue_request(queue, memory_request(encoded, compression, 16 * KIB, tag))
            .unwrap();
        factory.submit(queue).unwrap();
    }

    let first = factory
        .process_next_gpu_batch(&context, 4, None)
        .unwrap()
        .unwrap();
    let (first_output, first_results) = completed_batch(first);
    assert_eq!(first_results[0].tag, 80);
    let second = factory
        .process_next_gpu_batch(&context, 4, None)
        .unwrap()
        .unwrap();
    let (_second_output, second_results) = completed_batch(second);
    assert_eq!(second_results[0].tag, 40);
    drop(first_output);
}

#[test]
fn one_bad_compressed_request_fails_without_corrupting_neighbors() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 128);
    let (good_encoded, good_compression, good_plain) = mixed_case(3, 32 * KIB);
    factory
        .enqueue_request(
            queue,
            memory_request(good_encoded, good_compression, 32 * KIB, 1),
        )
        .unwrap();
    factory
        .enqueue_request(
            queue,
            memory_request(vec![0xff], Compression::Lz4Block, 32 * KIB, 2),
        )
        .unwrap();
    let (third_encoded, third_compression, third_plain) = mixed_case(1, 32 * KIB);
    factory
        .enqueue_request(
            queue,
            memory_request(third_encoded, third_compression, 32 * KIB, 3),
        )
        .unwrap();
    factory.submit(queue).unwrap();

    let batch = factory
        .process_next_gpu_batch(&context, 8, None)
        .unwrap()
        .unwrap();
    let (output, results) = completed_batch(batch);
    assert_eq!(results.len(), 3);
    let first = *results[0].result.as_ref().unwrap();
    assert_eq!(
        &output.as_bytes()[first.offset..first.offset + first.len],
        good_plain.as_slice()
    );
    assert!(results[1].result.is_err());
    let third = *results[2].result.as_ref().unwrap();
    assert_eq!(
        &output.as_bytes()[third.offset..third.offset + third.len],
        third_plain.as_slice()
    );
    let record = factory.retrieve_error_record(queue).unwrap();
    assert_eq!(record.failure_count, 1);
}

#[test]
fn cancellation_before_and_during_execution_suppresses_publication() {
    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 128);
    for index in 0..4 {
        let (encoded, compression, _) = mixed_case(index, 32 * KIB);
        factory
            .enqueue_request(
                queue,
                memory_request(encoded, compression, 32 * KIB, index as u64 + 1),
            )
            .unwrap();
    }
    factory.submit(queue).unwrap();

    let token = GpuBatchCancellation::new();
    token.cancel();
    let context = NativeCompute::new().expect("native Metal device");
    let cancelled = factory
        .process_next_gpu_batch(&context, 4, Some(&token))
        .unwrap()
        .unwrap();
    assert!(matches!(
        cancelled,
        StorageGpuBatchCompletion::Cancelled { requests: 4, .. }
    ));
    assert_eq!(factory.pending_source_bytes(), 0);

    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 128);
    for index in 0..8 {
        let (encoded, compression, _) = mixed_case(index, 128 * KIB);
        factory
            .enqueue_request(
                queue,
                memory_request(encoded, compression, 128 * KIB, index as u64 + 1),
            )
            .unwrap();
    }
    factory.submit(queue).unwrap();
    let token = Arc::new(GpuBatchCancellation::new());
    let outcome = std::thread::scope(|scope| {
        let worker_token = Arc::clone(&token);
        let worker = scope.spawn(move || {
            let context = NativeCompute::new().expect("native Metal device");
            factory.process_next_gpu_batch(&context, 8, Some(&worker_token))
        });
        token.cancel();
        worker.join().unwrap()
    });
    assert!(matches!(
        outcome.unwrap().unwrap(),
        StorageGpuBatchCompletion::Cancelled { requests: 8, .. }
    ));
}

#[test]
fn batch_input_backpressure_is_atomic_before_sources_are_read() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 128);
    for index in 0..64usize {
        // zlib level zero expands each 256 KiB stored payload slightly. Sixty-four
        // requests therefore exceed the 16 MiB aggregate encoded batch budget.
        let original = patterned(256 * KIB, index);
        let encoded = zlib_encode(&original, 0);
        factory
            .enqueue_request(
                queue,
                memory_request(encoded, Compression::Zlib, 256 * KIB, index as u64 + 1),
            )
            .unwrap();
    }
    factory.submit(queue).unwrap();
    let error = factory
        .process_next_gpu_batch(&context, 64, None)
        .err()
        .expect("aggregate input budget must fail");
    assert!(matches!(error, GpuBatchError::BatchLimit(_)));
    let info = factory.query_queue(queue).unwrap();
    assert_eq!(info.submitted, 64);
    assert!(factory.pending_source_bytes() > 16 * 1024 * 1024);
}

#[test]
fn gpu_batch_stops_at_fifo_markers() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 128);
    for index in 0..2 {
        let (encoded, compression, _) = mixed_case(index, 16 * KIB);
        factory
            .enqueue_request(
                queue,
                memory_request(encoded, compression, 16 * KIB, index as u64 + 1),
            )
            .unwrap();
    }
    let fence = Arc::new(xenora_streaming::signal::StreamFence::new(0));
    factory
        .enqueue_signal(queue, Arc::clone(&fence), 77)
        .unwrap();
    let (encoded, compression, _) = mixed_case(3, 16 * KIB);
    factory
        .enqueue_request(queue, memory_request(encoded, compression, 16 * KIB, 9))
        .unwrap();
    factory.submit(queue).unwrap();

    let first = factory
        .process_next_gpu_batch(&context, 8, None)
        .unwrap()
        .unwrap();
    let (_output, results) = completed_batch(first);
    assert_eq!(results.len(), 2);
    assert!(
        factory
            .process_next_gpu_batch(&context, 8, None)
            .unwrap()
            .is_none(),
        "the fence marker must not be folded into a GPU request batch"
    );
    assert!(matches!(
        factory.process_next(),
        Some(StorageCompletion::Fence { value: 77, .. })
    ));
    let last = factory
        .process_next_gpu_batch(&context, 8, None)
        .unwrap()
        .unwrap();
    let (_output, results) = completed_batch(last);
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].tag, 9);
}

#[test]
fn lz4_frame_front_entry_is_refused_without_consuming_cpu_only_work() {
    let context = NativeCompute::new().expect("native Metal device");
    let mut factory = StorageFactory::new();
    let queue = memory_queue(&mut factory, Priority::Normal, 16);
    let payload = b"frame payload stays on the CPU path";
    let frame = uncompressed_lz4_frame(payload);
    factory
        .enqueue_request(
            queue,
            memory_request(frame, Compression::Lz4Frame, payload.len(), 44),
        )
        .unwrap();
    factory.submit(queue).unwrap();

    let error = factory
        .process_next_gpu_batch(&context, 4, None)
        .err()
        .expect("LZ4 frames are not GPU block codec work");
    assert!(matches!(error, GpuBatchError::InvalidRequest(_)));
    assert_eq!(factory.query_queue(queue).unwrap().submitted, 1);
    let completion = factory.process_next().expect("CPU scheduler entry");
    let StorageCompletion::Request { result, .. } = completion else {
        panic!("front entry remains the original request")
    };
    assert_eq!(result.unwrap(), payload);
}
