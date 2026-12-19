from typing import Optional, List, Literal
from pydantic import BaseModel, Field
from .common import Address as Addr

class Spec(BaseModel):
    """A spec."""

    name: str = Field(..., min_length=1, description="The name of the thing.")
    replicas: Optional[int] = Field(None, ge=0, le=10, description="How many replicas.")
    tags: List[str] = []
    mode: Literal["a", "b"] = "a"
    address: Optional[Addr] = None
