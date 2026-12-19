import { Want } from '@kit.AbilityKit';
import { unifiedDataChannel, uniformTypeDescriptor } from '@kit.ArkData';
import { util } from '@kit.ArkTS';
import { fileIo } from '@kit.CoreFileKit';
import { image } from '@kit.ImageKit';
import { hilog } from '@kit.PerformanceAnalysisKit';
import { systemShare } from '@kit.ShareKit';
import {
  classifyInboundUtdAndName,
  extractFileNameFromUri,
  INBOUND_LIMITS,
  InboundItemQueue,
  InboundQueueItem,
  InboundSource,
} from './inbound-share';

export const inboundQueue: InboundItemQueue = new InboundItemQueue(INBOUND_LIMITS.maxQueueItems);

let nextInboundSeq: number = 0;

function makeInboundId(source: InboundSource): string {
  nextInboundSeq += 1;
  return `${source}-${Date.now()}-${nextInboundSeq}`;
}

export interface DropIngestResult {
  accepted: number;
  rejectedReasons: string[];
}

function encodeBase64Bytes(bytes: Uint8Array): string {
  const helper = new util.Base64Helper();
  return helper.encodeToStringSync(bytes);
}

async function transcodeImageFdToJpegDataUrl(fd: number): Promise<string> {
  const source = image.createImageSource(fd);
  let pixelMap: image.PixelMap | null = null;
  let packer: image.ImagePacker | null = null;
  try {
    const info = await source.getImageInfo();
    const maxDim = INBOUND_LIMITS.maxImageDimensionPx;
    let targetWidth = info.size.width;
    let targetHeight = info.size.height;
    if (targetWidth > maxDim || targetHeight > maxDim) {
      if (targetWidth >= targetHeight) {
        targetHeight = Math.max(1, Math.round((targetHeight * maxDim) / targetWidth));
        targetWidth = maxDim;
      } else {
        targetWidth = Math.max(1, Math.round((targetWidth * maxDim) / targetHeight));
        targetHeight = maxDim;
      }
    }
    const decodingOptions: image.DecodingOptions = {
      desiredSize: { width: targetWidth, height: targetHeight },
    };
    pixelMap = await source.createPixelMap(decodingOptions);
    packer = image.createImagePacker();
    const packOptions: image.PackingOption = {
      format: 'image/jpeg',
      quality: 86,
    };
    const packedBuffer = await packer.packToData(pixelMap, packOptions);
    const b64 = encodeBase64Bytes(new Uint8Array(packedBuffer));
    return `data:image/jpeg;base64,${b64}`;
  } finally {
    if (packer) {
      try {
        await packer.release();
      } catch (error) {
        hilog.warn(0x0000, 'HumanAgent', 'ImagePacker release failed: %{public}s', String(error));
      }
    }
    if (pixelMap) {
      try {
        await pixelMap.release();
      } catch (error) {
        hilog.warn(0x0000, 'HumanAgent', 'PixelMap release failed: %{public}s', String(error));
      }
    }
    try {
      await source.release();
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'ImageSource release failed: %{public}s', String(error));
    }
  }
}

export async function readUriAsInboundItem(
  uri: string,
  utd: string,
  title: string,
  source: InboundSource,
): Promise<InboundQueueItem> {
  const fileName = extractFileNameFromUri(uri, title);
  const classified = classifyInboundUtdAndName(utd, fileName);
  const file = fileIo.openSync(uri, fileIo.OpenMode.READ_ONLY);
  try {
    const stat = fileIo.statSync(file.fd);
    if (stat.size <= 0) {
      throw new Error(`文件「${fileName}」为空`);
    }
    if (stat.size > INBOUND_LIMITS.maxFileBytes) {
      throw new Error(`文件「${fileName}」超过 25MB 上限`);
    }

    if (
      classified.kind === 'image' &&
      (classified.needsImageTranscode || stat.size > INBOUND_LIMITS.maxImageTranscodeThresholdBytes)
    ) {
      const dataUrl = await transcodeImageFdToJpegDataUrl(file.fd);
      const jpegName = fileName.replace(/\.(heic|heif)$/i, '.jpg');
      return {
        id: makeInboundId(source),
        source,
        kind: 'image',
        name: jpegName,
        mimeType: 'image/jpeg',
        sizeBytes: stat.size,
        dataUrl,
      };
    }

    const buffer = new ArrayBuffer(stat.size);
    const readBytes = fileIo.readSync(file.fd, buffer);
    if (readBytes <= 0) {
      throw new Error(`读取文件「${fileName}」失败`);
    }
    const view = new Uint8Array(buffer, 0, readBytes);
    const b64 = encodeBase64Bytes(view);

    if (classified.kind === 'image') {
      return {
        id: makeInboundId(source),
        source,
        kind: 'image',
        name: fileName,
        mimeType: classified.mimeType,
        sizeBytes: readBytes,
        dataUrl: `data:${classified.mimeType};base64,${b64}`,
      };
    }
    return {
      id: makeInboundId(source),
      source,
      kind: 'file',
      name: fileName,
      mimeType: classified.mimeType,
      sizeBytes: readBytes,
      dataBase64: b64,
    };
  } finally {
    try {
      fileIo.closeSync(file);
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Close inbound fd failed: %{public}s', String(error));
    }
  }
}

export async function ingestShareWant(want: Want): Promise<number> {
  if (want.action !== 'ohos.want.action.sendData') {
    return 0;
  }
  let sharedData: systemShare.SharedData;
  try {
    sharedData = await systemShare.getSharedData(want);
  } catch (error) {
    hilog.error(0x0000, 'HumanAgent', 'systemShare.getSharedData failed: %{public}s', String(error));
    return 0;
  }
  const records = sharedData.getRecords();
  const limit = Math.min(records.length, INBOUND_LIMITS.maxItemsPerBatch);
  let accepted = 0;

  for (let i = 0; i < limit; i++) {
    const record = records[i];
    const utd = record.utd ?? '';
    const title = record.title ?? '';
    if (record.uri && record.uri.length > 0) {
      try {
        const item = await readUriAsInboundItem(record.uri, utd, title, 'system_share');
        inboundQueue.enqueue(item);
        accepted += 1;
      } catch (error) {
        hilog.error(0x0000, 'HumanAgent', 'Share record read failed: %{public}s', String(error));
      }
      continue;
    }
    const content = (record.content ?? '').trim();
    if (content.length > 0 || title.trim().length > 0) {
      const isUrl = /^https?:\/\//i.test(content);
      inboundQueue.enqueue({
        id: makeInboundId('system_share'),
        source: 'system_share',
        kind: 'text',
        name: title || 'shared-text',
        mimeType: 'text/plain',
        sizeBytes: content.length,
        text: isUrl ? '' : content,
        url: isUrl ? content : '',
        title: title.trim(),
      });
      accepted += 1;
    }
  }
  hilog.info(0x0000, 'HumanAgent', 'System share ingested count=%{public}d', accepted);
  return accepted;
}

export async function ingestDropEvent(event: DragEvent): Promise<DropIngestResult> {
  const rejectedReasons: string[] = [];
  let unifiedData: unifiedDataChannel.UnifiedData | null = null;
  try {
    unifiedData = event.getData();
  } catch (error) {
    hilog.error(0x0000, 'HumanAgent', 'Drop getData failed: %{public}s', String(error));
    return { accepted: 0, rejectedReasons: ['无法读取拖入数据'] };
  }
  if (!unifiedData) {
    return { accepted: 0, rejectedReasons: ['拖入数据为空'] };
  }
  const records = unifiedData.getRecords();
  const limit = Math.min(records.length, INBOUND_LIMITS.maxItemsPerBatch);
  let accepted = 0;

  for (let i = 0; i < limit; i++) {
    const rec = records[i];
    const recType = rec.getType();
    try {
      if (recType === uniformTypeDescriptor.UniformDataType.IMAGE) {
        const imgRec = rec as unifiedDataChannel.Image;
        if (imgRec.imageUri) {
          const item = await readUriAsInboundItem(imgRec.imageUri, recType, '', 'superhub');
          inboundQueue.enqueue(item);
          accepted += 1;
        }
      } else if (recType === uniformTypeDescriptor.UniformDataType.FILE ||
        recType === uniformTypeDescriptor.UniformDataType.MEDIA ||
        recType === uniformTypeDescriptor.UniformDataType.TEXT ||
        recType === uniformTypeDescriptor.UniformDataType.ARCHIVE ||
        recType === uniformTypeDescriptor.UniformDataType.PDF) {
        const fileRec = rec as unifiedDataChannel.File;
        if (fileRec.uri) {
          const item = await readUriAsInboundItem(fileRec.uri, recType, '', 'superhub');
          inboundQueue.enqueue(item);
          accepted += 1;
        }
      } else if (recType === uniformTypeDescriptor.UniformDataType.PLAIN_TEXT) {
        const textRec = rec as unifiedDataChannel.PlainText;
        const text = (textRec.textContent ?? '').trim();
        if (text.length > 0) {
          inboundQueue.enqueue({
            id: makeInboundId('superhub'),
            source: 'superhub',
            kind: 'text',
            name: 'dropped-text',
            mimeType: 'text/plain',
            sizeBytes: text.length,
            text,
          });
          accepted += 1;
        }
      } else if (recType === uniformTypeDescriptor.UniformDataType.HYPERLINK) {
        const linkRec = rec as unifiedDataChannel.Hyperlink;
        const url = (linkRec.url ?? '').trim();
        const desc = (linkRec.description ?? '').trim();
        if (url.length > 0 || desc.length > 0) {
          inboundQueue.enqueue({
            id: makeInboundId('superhub'),
            source: 'superhub',
            kind: 'text',
            name: desc || 'dropped-link',
            mimeType: 'text/plain',
            sizeBytes: url.length + desc.length,
            title: desc,
            url,
          });
          accepted += 1;
        }
      } else {
        const maybeFile = rec as unifiedDataChannel.File;
        if (typeof maybeFile.uri === 'string' && maybeFile.uri.length > 0) {
          const item = await readUriAsInboundItem(maybeFile.uri, recType, '', 'superhub');
          inboundQueue.enqueue(item);
          accepted += 1;
        } else {
          rejectedReasons.push(`暂不支持的拖入类型: ${recType}`);
        }
      }
    } catch (error) {
      const msg = error instanceof Error ? error.message : String(error);
      hilog.error(0x0000, 'HumanAgent', 'Drop record failed: %{public}s', msg);
      rejectedReasons.push(msg);
    }
  }

  if (accepted > 0) {
    try {
      event.setResult(DragResult.DRAG_SUCCESSFUL);
    } catch (error) {
      hilog.warn(0x0000, 'HumanAgent', 'Drop setResult failed: %{public}s', String(error));
    }
  }
  return { accepted, rejectedReasons };
}
