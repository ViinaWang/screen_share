"""One PipeWire source, one bounded latest-frame queue. The fd comes only from the picker."""
import asyncio
import fractions
import time
from arch_runtime import enable_arch_runtime
enable_arch_runtime()
import gi
gi.require_version('Gst','1.0')
gi.require_version('GstVideo','1.0')
from gi.repository import Gst, GstVideo
import av
import numpy as np
from aiortc import VideoStreamTrack
from aiortc.mediastreams import MediaStreamError


class Capture(VideoStreamTrack):
    def __init__(self,portal):
        super().__init__()
        Gst.init(None)
        self.portal=portal
        self.pipeline=Gst.parse_launch('pipewiresrc name=source ! queue leaky=downstream max-size-buffers=1 max-size-bytes=0 max-size-time=0 ! videoconvert ! videoscale ! video/x-raw,format=BGRA,width=(int)[1,1920],height=(int)[1,1080] ! appsink name=out max-buffers=1 drop=true sync=false')
        source=self.pipeline.get_by_name('source')
        source.set_property('fd',portal.fd)
        if portal.serial and source.find_property('target-object'):
            source.set_property('target-object',str(portal.serial))
        else:
            source.set_property('path',str(portal.node))
        self.out=self.pipeline.get_by_name('out')
        self.started=time.monotonic()
        if self.pipeline.set_state(Gst.State.PLAYING)==Gst.StateChangeReturn.FAILURE:
            self.stop()
            raise RuntimeError('PipeWire stream could not start')

    async def recv(self):
        while self.readyState=='live' and not self.portal.dead.is_set():
            sample=await asyncio.to_thread(self.out.emit,'try-pull-sample',Gst.SECOND//5)
            if sample is None:
                message=self.pipeline.get_bus().pop_filtered(Gst.MessageType.ERROR|Gst.MessageType.EOS)
                if message: self.portal.dead.set();break
                continue
            info=GstVideo.VideoInfo.new_from_caps(sample.get_caps())
            b=sample.get_buffer()
            pixels=b.extract_dup(0,b.get_size())
            frame=np.ndarray((info.height,info.width,4),np.uint8,buffer=pixels,offset=info.offset[0],strides=(info.stride[0],4,1))
            v=av.VideoFrame.from_ndarray(frame,format='bgra')
            v.pts=round((time.monotonic()-self.started)*90000);v.time_base=fractions.Fraction(1,90000)
            return v
        raise MediaStreamError

    def stop(self):
        super().stop()
        self.pipeline.set_state(Gst.State.NULL)
