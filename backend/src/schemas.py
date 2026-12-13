# -*- coding: utf-8 -*-
from typing import Optional
from pydantic import BaseModel, Field


class ChatRequest(BaseModel):
    message: str
    direct: bool = False
    show_thinking: bool = False
    modo: str = "local"
    model: Optional[str] = None
    api_key: Optional[str] = None
    temperature: Optional[float] = Field(default=None, ge=0.0, le=2.0)
    top_p: Optional[float] = Field(default=None, ge=0.0, le=1.0)
    top_k: Optional[int] = Field(default=None, ge=1, le=1000)
    repeat_penalty: Optional[float] = Field(default=None, ge=0.5, le=3.0)
    num_ctx: Optional[int] = Field(default=None, ge=256, le=262144)
    num_predict: Optional[int] = Field(default=None, ge=1, le=65536)
    system_prompt: Optional[str] = None


class TopicRequest(BaseModel):
    topic: str
    modo: str = "local"
    model: Optional[str] = None
    api_key: Optional[str] = None


class PresentationRequest(BaseModel):
    topic: str
    output_path: Optional[str] = None
    theme: str = "professional"
    modo: str = "local"
    filename: Optional[str] = None
    template: Optional[str] = None
    model: Optional[str] = None
    api_key: Optional[str] = None
    source_content: Optional[str] = None
    temperature: Optional[float] = Field(default=None, ge=0.0, le=2.0)
    top_p: Optional[float] = Field(default=None, ge=0.0, le=1.0)
    top_k: Optional[int] = Field(default=None, ge=1, le=1000)
    repeat_penalty: Optional[float] = Field(default=None, ge=0.5, le=3.0)
    num_ctx: Optional[int] = Field(default=None, ge=256, le=262144)
    system_prompt: Optional[str] = None


class DocumentRequest(BaseModel):
    topic: str
    output_path: Optional[str] = None
    style: str = "professional"
    modo: str = "local"
    filename: Optional[str] = None
    template: Optional[str] = None
    model: Optional[str] = None
    api_key: Optional[str] = None
    source_content: Optional[str] = None
    temperature: Optional[float] = Field(default=None, ge=0.0, le=2.0)
    top_p: Optional[float] = Field(default=None, ge=0.0, le=1.0)
    top_k: Optional[int] = Field(default=None, ge=1, le=1000)
    repeat_penalty: Optional[float] = Field(default=None, ge=0.5, le=3.0)
    num_ctx: Optional[int] = Field(default=None, ge=256, le=262144)
    system_prompt: Optional[str] = None


class TipsRequest(BaseModel):
    software: str


class DigestRequest(BaseModel):
    file_path: str
    output_path: Optional[str] = None
    instrucciones: Optional[str] = None
    modo: str = "local"
    model: Optional[str] = None
    vision_model: Optional[str] = None
    api_key: Optional[str] = None


class CorrectRequest(BaseModel):
    text: str
